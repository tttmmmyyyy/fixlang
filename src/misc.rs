use crate::{
    ast::name::Name,
    constants::{COMPILER_THREAD_STACK_SIZE, TEMPORARY_SRC_PATH},
    error::Errors,
    hash::{md5_hex, md5_u64},
    parse::sourcefile::{SourceFile, SourceOrigin},
    project_fs::{
        create_dir_guarding_project_links, remove_abandoned_temporary_files, replace_file,
        DOT_FIXLANG_LINK_HINT,
    },
};
use colored::{control, Colorize};
use fxhash::{FxHashMap, FxHashSet};
use rand::{thread_rng, Rng};
use std::{
    env, fs,
    hash::Hash,
    io::{self, IsTerminal},
    mem,
    panic::resume_unwind,
    path::{Path, PathBuf},
    sync::{mpsc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

/// The map the compiler holds its data in. `fxhash` is fast on the short string keys the compiler
/// looks values up by, and hashes from a fixed seed, at the cost of the resistance to chosen-key
/// collisions a random seed gives.
pub type Map<K, V> = FxHashMap<K, V>;

/// A map holding the given key-value pairs. When a key is given more than once, the value that
/// comes last is the one kept.
pub fn make_map<K: Eq + Hash, V>(kvs: impl IntoIterator<Item = (K, V)>) -> Map<K, V> {
    let mut map = Map::default();
    for (k, v) in kvs {
        map.insert(k, v);
    }
    map
}

/// The set the compiler holds its data in, hashed by `fxhash` as `Map` is.
pub type Set<T> = FxHashSet<T>;

/// A set holding the given elements, with an element that appears several times held once.
pub fn make_set<T: Eq + Hash>(iter: impl IntoIterator<Item = T>) -> Set<T> {
    let mut set = Set::default();
    for elem in iter {
        set.insert(elem);
    }
    set
}

/// Run `f` on a stack grown on demand, so a deeply recursive traversal — the RC IR passes over a
/// continuation chain, type checking over a nested expression — does not overflow the stack on a
/// deeply nested input.
pub fn grow_stack<R>(f: impl FnOnce() -> R) -> R {
    // Allocate another 1 MiB of stack whenever less than 64 KiB of it remains.
    stacker::maybe_grow(64 * 1024, 1024 * 1024, f)
}

/// Spawn a thread whose stack (`COMPILER_THREAD_STACK_SIZE`) is large enough for the
/// compiler's recursion over deeply nested user expressions. The program's expression tree has
/// unbounded depth, so a thread spawned with the default stack overflows on deep inputs.
pub fn spawn_compiler_thread<F, T>(f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    compiler_thread_builder()
        .spawn(f)
        .expect("failed to spawn a compiler thread")
}

/// A builder of a thread whose stack (`COMPILER_THREAD_STACK_SIZE`) is large enough for the
/// compiler's recursion over deeply nested user expressions.
fn compiler_thread_builder() -> thread::Builder {
    thread::Builder::new().stack_size(COMPILER_THREAD_STACK_SIZE)
}

/// The values the given threads returned, in the order the threads are given.
///
/// A thread that panicked carries its panic on from here, once **every** thread has been joined.
pub fn join_compiler_threads<T>(threads: Vec<JoinHandle<T>>) -> Vec<T> {
    values_or_first_panic(threads.into_iter().map(|thread| thread.join()))
}

/// The values of the joined threads `results`, in their order, consuming every one of them before
/// carrying on a panic.
///
/// A thread that panicked carries its panic on from here, once **every** thread has been joined:
/// unwinding tears down the state the compiler works on, and a thread still running under it reads
/// and writes memory that is being freed, which crashes the process on top of the panic that was
/// meant to be reported.
fn values_or_first_panic<T>(results: impl Iterator<Item = thread::Result<T>>) -> Vec<T> {
    let mut values = vec![];
    let mut panic_payload = None;
    for result in results {
        match result {
            Ok(value) => values.push(value),
            // Of the threads that panicked, the earliest in the list is the one whose payload is
            // carried on, by `resume_unwind`: that thread has already reported through the panic
            // hook, and a joined payload is an opaque `Box<dyn Any>`, so raising it as a fresh
            // panic would report a second time and call it an unknown error.
            Err(payload) => panic_payload = panic_payload.or(Some(payload)),
        }
    }
    if let Some(payload) = panic_payload {
        resume_unwind(payload);
    }
    values
}

/// Runs `f` on each of `items`, on up to `num_threads` compiler threads, or on the calling thread
/// alone when `num_threads` is 1 or less. Each thread takes the next remaining item as soon as
/// it finishes one.
pub fn for_each_on_compiler_threads<T: Send>(
    items: Vec<T>,
    num_threads: usize,
    f: impl Fn(T) + Sync,
) {
    map_on_compiler_threads(items, num_threads, f);
}

/// `f` applied to each of `items`, in the order of `items`, computed on up to `num_threads`
/// compiler threads, or on the calling thread alone when `num_threads` is 1 or less.
///
/// Each thread takes the next item left as soon as it finishes one, so an item that costs far more
/// than the rest holds up one thread and leaves the others working. The results come back in the
/// order of `items` however the threads interleave, so a caller that puts them into a `Map` one by
/// one builds the same map as a sequential loop does.
pub fn map_on_compiler_threads<T, R>(
    items: Vec<T>,
    num_threads: usize,
    f: impl Fn(T) -> R + Sync,
) -> Vec<R>
where
    T: Send,
    R: Send,
{
    let mut results = (0..items.len()).map(|_| None).collect::<Vec<Option<R>>>();
    consume_on_compiler_threads(
        items.into_iter().enumerate().collect(),
        num_threads,
        |(idx, item)| (idx, f(item)),
        |(idx, result)| results[idx] = Some(result),
    );
    results.into_iter().map(Option::unwrap).collect()
}

/// Runs `f` on each of `items` on up to `num_threads` compiler threads, or on the calling thread
/// alone when `num_threads` is 1 or less, and hands each result to `consume` on the calling thread
/// as soon as it is ready.
///
/// Each thread takes the next item left as soon as it finishes one, so an item that costs far more
/// than the rest holds up one thread and leaves the others working.
///
/// The results reach `consume` in the order they become ready, and `consume` runs while the threads
/// go on with the remaining items. A thread whose result would make more than `num_threads` results
/// wait for `consume` waits until `consume` takes one. So what a result holds is freed as soon as
/// `consume` is done with it, and at most twice `num_threads` results are held at once besides the
/// one in `consume`.
pub fn consume_on_compiler_threads<T, R>(
    items: Vec<T>,
    num_threads: usize,
    f: impl Fn(T) -> R + Sync,
    mut consume: impl FnMut(R),
) where
    T: Send,
    R: Send,
{
    if num_threads <= 1 || items.len() <= 1 {
        for item in items {
            consume(f(item));
        }
        return;
    }
    let thread_count = num_threads.min(items.len());
    let queue = Mutex::new(items.into_iter());
    let (queue, f) = (&queue, &f);
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::sync_channel(thread_count);
        let threads = (0..thread_count)
            .map(|_| {
                let sender = sender.clone();
                compiler_thread_builder()
                    .spawn_scoped(scope, move || loop {
                        let next = queue.lock().unwrap().next();
                        let Some(item) = next else {
                            break;
                        };
                        // The receiver is gone only when `consume` panicked, which the scope
                        // carries on once every thread has stopped.
                        if sender.send(f(item)).is_err() {
                            break;
                        }
                    })
                    .expect("failed to spawn a compiler thread")
            })
            .collect::<Vec<_>>();
        // The loop ends once every thread has dropped its sender, the ones that panicked included.
        drop(sender);
        for result in receiver {
            consume(result);
        }
        values_or_first_panic(threads.into_iter().map(|thread| thread.join()));
    });
}

/// The name a source is saved under in the temporary directory: `file_name` with `hash` — a digest
/// of the source's content — inserted before the `.fix` extension, so that two sources of the same
/// name and different content are saved side by side.
pub fn temporary_source_name(file_name: &str, hash: &str) -> String {
    format!("{}.{}.fix", file_name, hash)
}

/// The path a source is saved at: `TEMPORARY_SRC_PATH` joined with the name
/// `temporary_source_name` builds from `file_name` and `hash`.
pub fn temporary_source_path(file_name: &str, hash: &str) -> PathBuf {
    let file_name = temporary_source_name(file_name, hash);
    PathBuf::from(TEMPORARY_SRC_PATH).join(file_name)
}

/// Saves `source` in the temporary directory, under a name built from `file_name` and a digest of
/// the content, and answers with the source file it was saved as.
///
/// A regular file at the path that already holds the source is kept, so a build whose sources are
/// all saved writes nothing. Otherwise the source is written to a new file in the same directory and
/// renamed onto the path, so a build that reads the file while another thread or process saves the
/// same source reads all of it; whatever was at the path is replaced, and what a symbolic link there
/// points to is left as it was. A save that writes also removes the new files that interrupted saves
/// left in the directory long ago.
pub fn save_temporary_source(source: &str, file_name: &str) -> Result<SourceFile, Errors> {
    let hash = md5_hex(source);
    let path = temporary_source_path(file_name, &hash);
    let dir = create_dir_guarding_project_links(path.parent().unwrap(), DOT_FIXLANG_LINK_HINT)?;
    let file = dir.join(path.file_name().unwrap());
    let saved = fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
        && fs::read(&file).is_ok_and(|content| content == source.as_bytes());
    if !saved {
        remove_abandoned_temporary_files(&dir);
        replace_file(&file, |tmp_path| fs::write(tmp_path, source)).map_err(|e| {
            Errors::from_msg(format!(
                "Failed to write temporary file \"{}\": {}",
                file_name, e
            ))
        })?;
    }

    let source_file = SourceFile::from_file_path_and_content(path, source.to_string());
    Ok(source_file)
}

/// Saves `source`, assembled from the lines `origin` records, in the temporary directory as
/// `save_temporary_source` does, under a name beginning with `file_name`, and answers with the
/// source file carrying `origin`.
///
/// The name is decided by the origin as well as by the content, so that a source read back from a
/// cache, which carries its path, finds this content and this origin at that path.
pub fn save_assembled_source(
    source: &str,
    file_name: &str,
    origin: SourceOrigin,
) -> Result<SourceFile, Errors> {
    let origin_text = serde_json::to_string(&origin).expect("a `SourceOrigin` is written as JSON");
    let file_name = format!("{}.{}", file_name, md5_hex(&origin_text));
    Ok(save_temporary_source(source, &file_name)?.with_origin(origin))
}

/// The values of `results`, in the order they are produced, or the first error among them.
///
/// Iteration stops at that error, so the results behind it are never produced.
pub fn collect_results<T, E>(results: impl Iterator<Item = Result<T, E>>) -> Result<Vec<T>, E> {
    let mut ok_results = vec![];
    for result in results {
        match result {
            Ok(v) => ok_results.push(v),
            Err(e) => return Err(e),
        }
    }
    Ok(ok_results)
}

/// The value `o` holds, with a `None` at either level giving `None`.
pub fn flatten_opt<T>(o: Option<Option<T>>) -> Option<T> {
    match o {
        Some(o) => o,
        None => None,
    }
}

/// Every nonempty run of consecutive elements of `v`, ordered by where the run starts and then by
/// where it ends.
///
/// # Examples
/// `nonempty_subsequences(&vec![1, 2])` is `[[1], [1, 2], [2]]`.
#[allow(unused)]
pub fn nonempty_subsequences<T: Clone>(v: &Vec<T>) -> Vec<Vec<T>> {
    let mut runs = vec![];
    for i in 0..v.len() {
        for j in i..v.len() {
            runs.push(v[i..j + 1].to_vec());
        }
    }
    runs
}

/// Splits `v` into pieces averaging `mean_size` elements, each piece holding at least one element
/// and the pieces read in order giving back `v`.
///
/// A piece ends after an element whose name — the text `name_of` gives it — hashes into a
/// `1 / mean_size` slice of the numbers. Every boundary is therefore attached to an element rather
/// than to a count, so an element inserted among the others changes the piece it lands in and
/// leaves every other piece holding the elements it held, and a consumer keyed on a piece's
/// contents keeps them.
///
/// The lengths follow a geometric distribution, so a piece several times `mean_size` long is
/// uncommon rather than impossible.
///
/// # Examples
/// `mean_size` of 1 puts a boundary after every element, since every number is in a `1 / 1` slice.
pub fn split_at_name_boundaries<T>(
    v: Vec<T>,
    mean_size: usize,
    name_of: impl Fn(&T) -> String,
) -> Vec<Vec<T>> {
    assert!(mean_size > 0, "a piece holds at least one element");
    let mut pieces = vec![];
    let mut piece = vec![];
    for elem in v {
        let name_ends_piece = md5_u64(&name_of(&elem)) % mean_size as u64 == 0;
        piece.push(elem);
        if name_ends_piece {
            pieces.push(mem::take(&mut piece));
        }
    }
    if !piece.is_empty() {
        pieces.push(piece);
    }
    pieces
}

/// Appends `elem` to the vector `key` maps to, starting that vector when `key` maps to none.
pub fn insert_to_map_vec<K: Clone + Eq + Hash, V>(map: &mut Map<K, Vec<V>>, key: &K, elem: V) {
    if let Some(vec) = map.get_mut(key) {
        vec.push(elem);
    } else {
        map.insert(key.clone(), vec![elem]);
    }
}

/// Appends `elems`, in order, to the vector `key` maps to, starting that vector when `key` maps to
/// none.
pub fn insert_to_map_vec_many<K: Clone + Eq + Hash, V>(
    map: &mut Map<K, Vec<V>>,
    key: &K,
    elems: Vec<V>,
) {
    if let Some(vec) = map.get_mut(key) {
        vec.extend(elems);
    } else {
        map.insert(key.clone(), elems);
    }
}

/// The name of the function this macro is expanded in, without the path leading to it.
#[allow(unused)]
macro_rules! function_name {
    () => {{
        fn f() {}
        fn type_name_of<T>(_: T) -> &'static str {
            std::any::type_name::<T>()
        }
        let name = type_name_of(f);

        // Find and cut the rest of the path
        match &name[..name.len() - 3].rfind(':') {
            Some(pos) => &name[pos + 1..name.len() - 3],
            None => &name[..name.len() - 3],
        }
    }};
}

#[allow(unused_imports)]
pub(crate) use function_name;

/// The variable name for `n`, a letter followed by a number where the letters run out. Each `n` has
/// a name of its own.
///
/// # Examples
/// `number_to_varname(0)` is `a`, `number_to_varname(25)` is `z`, and `number_to_varname(26)` is
/// `a1`.
pub fn number_to_varname(n: usize) -> String {
    let mut varname = "".to_string();
    let mut n = n;
    let c = (n % 26) as u8 + 'a' as u8;
    varname.push(c as char);
    n /= 26;
    if n == 0 {
        return varname;
    }
    varname += &n.to_string();
    varname
}

/// `count` variable names, each differing from the others and from every name in `used_names`.
pub fn generate_fresh_varnames(count: usize, used_names: &Set<Name>) -> Vec<Name> {
    let mut fresh_names = Vec::with_capacity(count);
    let mut candidate_no = 0usize;
    for _ in 0..count {
        loop {
            let candidate = number_to_varname(candidate_no);
            candidate_no += 1;
            if !used_names.contains(&candidate) {
                fresh_names.push(candidate);
                break;
            }
        }
    }
    fresh_names
}

/// `path` taken against the current directory and canonicalized, so that two paths leading to one
/// file become one string and can be compared.
///
/// Canonicalization reads the file system, so the path has to lead to a file that exists.
pub fn to_absolute_path(path: &Path) -> Result<PathBuf, Errors> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match env::current_dir() {
            Err(e) => {
                return Err(Errors::from_msg(format!(
                    "Failed to get the current directory: {}",
                    e
                )));
            }
            Ok(cur_dir) => cur_dir.join(path),
        }
    };
    let canonicalized = absolute.canonicalize();
    if let Err(e) = canonicalized {
        return Err(Errors::from_msg(format!(
            "Failed to canonicalize path \"{}\": {}",
            path.to_string_lossy(),
            e
        )));
    }
    Ok(canonicalized.unwrap())
}

/// The path `target` written relative to the path `base`, so that `base` joined with the result
/// reaches `target`. A target that no sequence of steps from `base` reaches — one on another root,
/// or a relative path beside an absolute one — is answered with itself.
///
/// # Examples
/// `path_relative_to("/a/b/dep", "/a/b/root")` is `"../dep"`, and
/// `path_relative_to("/a/b/root/sub", "/a/b/root")` is `"sub"`.
pub fn path_relative_to(target: &Path, base: &Path) -> PathBuf {
    let mut target_rest = target.components().peekable();
    let mut base_rest = base.components().peekable();
    // A shared first component is what makes the steps below meaningful: with none of it, climbing
    // out of `base` leads somewhere the target cannot be named from.
    if target_rest.peek() != base_rest.peek() {
        return target.to_path_buf();
    }
    while target_rest.peek().is_some() && target_rest.peek() == base_rest.peek() {
        target_rest.next();
        base_rest.next();
    }
    let mut relative = PathBuf::new();
    for _ in base_rest {
        relative.push("..");
    }
    for component in target_rest {
        relative.push(component);
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    relative
}

/// Turns off the color of every message the compiler prints, when its error output goes somewhere
/// other than a terminal.
pub fn disable_colored_no_tty() {
    if !io::stderr().is_terminal() {
        control::set_override(false);
    }
}

/// Runs `attempt`, and runs it again after each of `waits` for as long as it fails in a way the next
/// attempt may not meet. The result is that of the last attempt, of which there are up to one more
/// than there are waits.
///
/// Each wait is scaled by a random factor between 0.5 and 1.5, so that the clients a single outage
/// cut off at once spread their next attempts over time, and the recovering server meets them a few
/// at a time.
///
/// # Arguments
///
/// * `action` - What `attempt` does, as a phrase that reads after "Failed to", for the message
///   shown before each wait.
/// * `transient_reason` - Why the attempt failed, where the next attempt may succeed, and `None`
///   where it would fail the same way.
pub fn retry_with_waits<T, E>(
    waits: &[Duration],
    action: &str,
    mut attempt: impl FnMut() -> Result<T, E>,
    transient_reason: impl Fn(&E) -> Option<String>,
) -> Result<T, E> {
    for wait in waits {
        let result = attempt();
        let Some(reason) = result.as_ref().err().and_then(&transient_reason) else {
            return result;
        };
        let wait = wait.mul_f64(thread_rng().gen_range(0.5..1.5));
        info_msg(&format!(
            "Failed to {} ({}); trying again in {:.1} s.",
            action,
            reason,
            wait.as_secs_f64()
        ));
        thread::sleep(wait);
    }
    attempt()
}

/// Prints `msg` to standard error under an `info` label.
pub fn info_msg(msg: &str) {
    eprintln!("{}: {}", "info".bright_blue().bold(), msg);
}

/// Prints `msg` to standard error under a `warning` label.
pub fn warn_msg(msg: &str) {
    eprintln!("{}: {}", "warning".yellow().bold(), color_hint_labels(msg));
}

/// `msg` with the `hint` label of each of its hint lines colored, for printing to a terminal.
///
/// A hint line starts with `hint:` and says what the user can do about what the message reports.
/// A message carries the label as plain text, since it also goes where a color has no meaning, such
/// as an editor, and gets the color where it is printed.
pub fn color_hint_labels(msg: &str) -> String {
    msg.split('\n')
        .map(|line| match strip_hint_label(line) {
            Some(hint) => format!("{}:{}", "hint".cyan().bold(), hint),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `msg` without its hint lines: what the message reports, with no word on what to do about it.
pub fn remove_hint_lines(msg: &str) -> String {
    msg.split('\n')
        .filter(|line| strip_hint_label(line).is_none())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What follows the label of `line` where `line` is a hint line, and `None` where it is another line
/// of a message.
fn strip_hint_label(line: &str) -> Option<&str> {
    line.strip_prefix("hint:")
}

/// `text` cut short where it is too long for a report to carry, with an ellipsis marking the cut.
///
/// A type or a constraint that trips one of the compiler's bounds can be a term of any size, and
/// the whole of one says no more than its beginning does.
pub fn shorten_for_report(text: String) -> String {
    /// How much of one term a report shows.
    const MAX_SHOWN_CHARS: usize = 200;

    match text.char_indices().nth(MAX_SHOWN_CHARS) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text,
    }
}

/// Splits `s` at spaces, keeping a quoted run of characters as one word.
///
/// Single and double quotes both quote, and a backslash makes the character after it part of the
/// word it stands in. The quotes and backslashes themselves stay out of the words returned.
pub fn split_string_by_unquoted_spaces(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current_word = String::new();
    let mut open_quote = None;
    let mut escaped = false; // true if the previous character is an escape character

    for c in s.chars() {
        if escaped {
            current_word.push(c);
            escaped = false;
            continue;
        }

        match c {
            ' ' if open_quote.is_none() => {
                if !current_word.is_empty() {
                    words.push(current_word.clone());
                    current_word.clear();
                }
            }
            '"' if open_quote.is_none() => open_quote = Some('"'),
            '"' if open_quote == Some('"') => open_quote = None,
            '\'' if open_quote.is_none() => open_quote = Some('\''),
            '\'' if open_quote == Some('\'') => open_quote = None,
            '\\' => escaped = true, // The next character is escaped
            _ => current_word.push(c),
        }
    }

    if !current_word.is_empty() {
        words.push(current_word);
    }

    words
}

/// Rewrites `s`, written in `UpperCamelCase`, as `lower_snake_case`.
///
/// Requires `s` to be ASCII alphanumeric.
pub fn upper_camel_to_lower_snake(s: &str) -> String {
    assert!(
        s.chars().all(|c| c.is_ascii_alphanumeric()),
        "Input must contain only ASCII alphanumeric characters"
    );

    let mut lower_snake = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                lower_snake.push('_');
            }
            lower_snake.push(c.to_ascii_lowercase());
        } else {
            lower_snake.push(c);
        }
    }
    lower_snake
}

#[cfg(test)]
mod tests {
    use super::{
        char_pos_to_utf16_pos, consume_on_compiler_threads, join_compiler_threads,
        map_on_compiler_threads, save_temporary_source, spawn_compiler_thread,
        split_at_name_boundaries, split_string_by_unquoted_spaces, upper_camel_to_lower_snake,
        utf16_pos_to_utf8_byte_pos, Set,
    };
    use crate::error::{any_to_string, panic_if_err};
    use std::fs;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::process;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    /// A comment line that no other run of the tests writes, so that a source opening with it is
    /// saved at a path no earlier run left a file at.
    fn comment_unique_to_this_run() -> String {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("// {} {}", process::id(), nonce)
    }

    /// Verifies that when several threads save one source at once, each reads the whole source back
    /// from the file it is answered with, including a thread that finds the file already there.
    #[test]
    fn test_a_source_saved_by_several_threads_at_once_reads_back_whole() {
        const THREAD_COUNT: usize = 8;
        const ROUNDS: usize = 20;
        for _ in 0..ROUNDS {
            // A source no earlier run saved, long enough that writing it takes a while.
            let source = Arc::new(format!(
                "{}\n{}",
                comment_unique_to_this_run(),
                "module Main;\n".repeat(1 << 14)
            ));
            let barrier = Arc::new(Barrier::new(THREAD_COUNT));
            let threads = (0..THREAD_COUNT)
                .map(|_| {
                    let source = source.clone();
                    let barrier = barrier.clone();
                    thread::spawn(move || {
                        barrier.wait();
                        let saved = panic_if_err(save_temporary_source(&source, "concurrent_save"));
                        let read = fs::read_to_string(&saved.file_path).unwrap();
                        (saved.file_path, read.len())
                    })
                })
                .collect::<Vec<_>>();
            let results = threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>();
            let _ = fs::remove_file(&results[0].0);
            for (_, read_len) in results {
                assert_eq!(read_len, source.len(), "a thread read the source in part");
            }
        }
    }

    /// Verifies that a file part-written at the path a source is saved at is replaced by the whole
    /// source.
    #[test]
    fn test_saving_a_source_replaces_a_part_written_file_at_its_path() {
        use super::{md5_hex, temporary_source_path};

        let source = format!("{}\nmodule Main;\n", comment_unique_to_this_run());
        let path = temporary_source_path("part_written", &md5_hex(&source));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &source[..source.len() / 2]).unwrap();

        let saved = save_temporary_source(&source, "part_written");
        let content = fs::read_to_string(&path);
        let _ = fs::remove_file(&path);
        panic_if_err(saved);

        assert_eq!(content.unwrap(), source);
    }

    /// Verifies that a symbolic link at the path a source is saved at is replaced by a file holding
    /// the source, and that what the link pointed to is left as it was.
    #[cfg(unix)]
    #[test]
    fn test_saving_a_source_replaces_a_link_at_its_path_leaving_the_target() {
        use super::{md5_hex, temporary_source_path};
        use std::os::unix::fs::symlink;
        use tempfile::TempDir;

        let source = format!("{}\nmodule Main;\n", comment_unique_to_this_run());
        let target_dir = TempDir::new().unwrap();
        let target = target_dir.path().join("data.txt");
        fs::write(&target, "important").unwrap();
        let path = temporary_source_path("link_at_path", &md5_hex(&source));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(&target, &path).unwrap();

        let saved = save_temporary_source(&source, "link_at_path");
        let is_file = fs::symlink_metadata(&path).map(|meta| meta.is_file());
        let content = fs::read_to_string(&path);
        let _ = fs::remove_file(&path);
        panic_if_err(saved);

        assert!(is_file.unwrap(), "the link at the path was kept");
        assert_eq!(content.unwrap(), source);
        assert_eq!(fs::read_to_string(&target).unwrap(), "important");
    }

    /// Every thread has finished by the time a worker's panic is carried on, so unwinding never
    /// tears down state that a thread still running is working on.
    #[test]
    fn test_join_compiler_threads_joins_every_thread() {
        const SLOW_THREAD_COUNT: usize = 3;
        let finished_count = Arc::new(AtomicUsize::new(0));

        // The thread that panics is joined first, so a collector that carries the panic on at the
        // first `Err` it sees leaves the slow threads running.
        let mut threads = vec![spawn_compiler_thread(|| {
            panic!("this thread panics on purpose")
        })];
        for _ in 0..SLOW_THREAD_COUNT {
            let finished_count = finished_count.clone();
            threads.push(spawn_compiler_thread(move || {
                thread::sleep(Duration::from_millis(500));
                finished_count.fetch_add(1, Ordering::SeqCst);
            }));
        }

        let joined = catch_unwind(AssertUnwindSafe(|| join_compiler_threads(threads)));
        assert!(joined.is_err(), "the worker's panic is carried on");
        assert_eq!(
            finished_count.load(Ordering::SeqCst),
            SLOW_THREAD_COUNT,
            "every thread has finished by the time the panic is carried on"
        );
    }

    /// The panic carried on holds the worker's own payload, so the renderer the compiler reports
    /// through still finds the message in it. Raising a fresh panic around the joined
    /// `Box<dyn Any>` would report the error a second time, and as `(unknown error)`.
    #[test]
    fn test_join_compiler_threads_carries_the_workers_own_payload() {
        const MESSAGE: &str = "this thread panics on purpose";
        let threads: Vec<JoinHandle<()>> = vec![spawn_compiler_thread(|| panic!("{}", MESSAGE))];

        let payload = catch_unwind(AssertUnwindSafe(|| join_compiler_threads(threads)))
            .expect_err("the worker's panic is carried on");
        assert_eq!(any_to_string(&*payload), MESSAGE);
    }

    /// The results come back in the order of the items, whatever order the threads finish them in.
    #[test]
    fn test_map_on_compiler_threads_returns_results_in_the_order_of_the_items() {
        const ITEM_COUNT: u64 = 8;
        let items = (0..ITEM_COUNT).collect::<Vec<_>>();
        let results = map_on_compiler_threads(items.clone(), 4, |i| {
            // The earlier an item, the longer it takes, so the threads finish the items in an order
            // other than theirs.
            thread::sleep(Duration::from_millis(50 * (ITEM_COUNT - i)));
            i * 10
        });
        assert_eq!(results, items.iter().map(|i| i * 10).collect::<Vec<_>>());
    }

    /// A panic of `f` on one item is carried on with its own payload, so the renderer the compiler
    /// reports through still finds the message in it.
    #[test]
    fn test_map_on_compiler_threads_carries_the_panic_of_f_with_its_payload() {
        const MESSAGE: &str = "f panics on purpose";
        let payload = catch_unwind(AssertUnwindSafe(|| {
            map_on_compiler_threads((0..8).collect(), 4, |i| {
                if i == 5 {
                    panic!("{}", MESSAGE);
                }
                i
            })
        }))
        .expect_err("the panic of f is carried on");
        assert_eq!(any_to_string(&*payload), MESSAGE);
    }

    /// Every item's result reaches `consume` once, and `consume` runs on the calling thread.
    #[test]
    fn test_consume_on_compiler_threads_consumes_each_result_once_on_the_calling_thread() {
        let caller = thread::current().id();
        let mut consumed = vec![];
        consume_on_compiler_threads(
            (0..16u64).collect(),
            4,
            |i| i * 10,
            |result| {
                assert_eq!(thread::current().id(), caller);
                consumed.push(result);
            },
        );
        consumed.sort();
        assert_eq!(consumed, (0..16u64).map(|i| i * 10).collect::<Vec<_>>());
    }

    /// While `consume` takes its time over a result, the threads stop once twice `num_threads`
    /// results wait for it besides the one in `consume`.
    #[test]
    fn test_consume_on_compiler_threads_holds_at_most_twice_num_threads_results() {
        const NUM_THREADS: usize = 2;
        let produced = AtomicUsize::new(0);
        let mut consumed = 0;
        let mut most_waiting = 0;
        consume_on_compiler_threads(
            (0..64).collect(),
            NUM_THREADS,
            |i: usize| {
                produced.fetch_add(1, Ordering::SeqCst);
                i
            },
            |_| {
                consumed += 1;
                if consumed == 1 {
                    // Long enough for threads that are not held back to finish every item.
                    thread::sleep(Duration::from_millis(200));
                }
                most_waiting = most_waiting.max(produced.load(Ordering::SeqCst) - consumed);
            },
        );
        assert_eq!(consumed, 64);
        assert!(
            most_waiting <= 2 * NUM_THREADS,
            "{} results waited for consume at once",
            most_waiting
        );
    }

    /// A result reaches `consume` while the threads still work on other items, so a caller that
    /// writes the results out holds only those not yet written.
    #[test]
    fn test_consume_on_compiler_threads_consumes_a_result_before_every_item_is_done() {
        let consumed_any = AtomicBool::new(false);
        let mut consumed = vec![];
        consume_on_compiler_threads(
            vec![0, 1],
            2,
            |i| {
                if i == 0 {
                    return (i, true);
                }
                // Item 1 waits for a result to have been consumed, giving up after a while so that
                // an implementation consuming nothing before every item is done fails instead of
                // hanging.
                let deadline = Instant::now() + Duration::from_secs(10);
                while !consumed_any.load(Ordering::SeqCst) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
                (i, consumed_any.load(Ordering::SeqCst))
            },
            |(i, saw)| {
                consumed_any.store(true, Ordering::SeqCst);
                consumed.push((i, saw));
            },
        );
        consumed.sort();
        assert_eq!(
            consumed,
            vec![(0, true), (1, true)],
            "item 1 finished before any result was consumed"
        );
    }

    /// A panic of `f` on one item is carried on with its own payload, so the renderer the compiler
    /// reports through still finds the message in it.
    #[test]
    fn test_consume_on_compiler_threads_carries_the_panic_of_f_with_its_payload() {
        const MESSAGE: &str = "f panics on purpose";
        let payload = catch_unwind(AssertUnwindSafe(|| {
            consume_on_compiler_threads(
                (0..8).collect(),
                4,
                |i| {
                    if i == 5 {
                        panic!("{}", MESSAGE);
                    }
                    i
                },
                |_| {},
            )
        }))
        .expect_err("the panic of f is carried on");
        assert_eq!(any_to_string(&*payload), MESSAGE);
    }

    /// The values come back in the order the threads were given, whatever order they finish in.
    #[test]
    fn test_join_compiler_threads_returns_values_in_the_order_given() {
        let threads = vec![
            // The first thread finishes last, so the assertion below tells the order of the
            // threads apart from the order they finished in.
            spawn_compiler_thread(|| {
                thread::sleep(Duration::from_millis(200));
                "first"
            }),
            spawn_compiler_thread(|| "second"),
        ];

        assert_eq!(join_compiler_threads(threads), vec!["first", "second"]);
    }

    /// Every piece a split produces holds at least one element, and the pieces read back as the
    /// input. A consumer turns each piece into a unit of work, so an empty piece is a unit with
    /// nothing in it, and an element the split drops is work nobody does.
    #[test]
    fn test_split_at_name_boundaries_pieces_are_nonempty() {
        for mean_size in 1..=5 {
            for len in 0..=12 {
                let v: Vec<usize> = (0..len).collect();
                let pieces = split_at_name_boundaries(v.clone(), mean_size, |n| n.to_string());
                assert!(
                    pieces.iter().all(|piece| !piece.is_empty()),
                    "mean_size = {}, len = {}",
                    mean_size,
                    len
                );
                assert_eq!(
                    pieces.concat(),
                    v,
                    "mean_size = {}, len = {}",
                    mean_size,
                    len
                );
            }
        }
    }

    /// The names of `count` elements, of the shape the name of a symbol has.
    fn element_names(count: usize) -> Vec<String> {
        (0..count)
            .map(|i| format!("Std::Array::value#{:04}", i))
            .collect()
    }

    /// An element inserted among the others changes at most two pieces: the one it lands in, and —
    /// when its own name ends a piece — the remainder that name cuts off. Every other piece holds
    /// the elements it held, however long the input running after the insertion is.
    #[test]
    fn test_split_at_name_boundaries_survives_an_insertion() {
        const MEAN_SIZE: usize = 128;

        // How many pieces an element inserted at index 1000 changes, out of an input of `len`
        // elements. Both lengths hold the same elements around that index, so the counts are of one
        // neighbourhood and differ only in how much follows it.
        let changed_piece_count = |len: usize| -> usize {
            let before = element_names(len);
            let mut after = before.clone();
            after.insert(1000, "Std::Array::value#0999b".to_string());

            let name_of = |s: &String| s.clone();
            let pieces_before: Set<Vec<String>> =
                split_at_name_boundaries(before, MEAN_SIZE, name_of)
                    .into_iter()
                    .collect();
            split_at_name_boundaries(after, MEAN_SIZE, name_of)
                .into_iter()
                .filter(|piece| !pieces_before.contains(piece))
                .count()
        };

        for len in [2_000, 8_000] {
            let changed = changed_piece_count(len);
            assert!(
                changed > 0,
                "the inserted element landed in no piece the split changed, out of {} elements",
                len
            );
            assert!(
                changed <= 2,
                "an insertion changed {} pieces of a {}-element input",
                changed,
                len
            );
        }
    }

    /// The pieces come out on the scale `mean_size` names. A rule that ends a piece far more often
    /// than one element in `mean_size` — a `name_of` giving every element the same text, a slice of
    /// the numbers wider than `1 / mean_size` — leaves pieces of a few elements each, and a piece is
    /// a unit of compilation.
    #[test]
    fn test_split_at_name_boundaries_pieces_are_of_the_size_asked_for() {
        const MEAN_SIZE: usize = 128;
        const LEN: usize = 2_000;

        let pieces =
            split_at_name_boundaries(element_names(LEN), MEAN_SIZE, |s: &String| s.clone());
        let mean_len = LEN / pieces.len();
        assert!(
            mean_len >= MEAN_SIZE / 4,
            "{} elements came out as {} pieces of {} elements on average, against a mean of {}",
            LEN,
            pieces.len(),
            mean_len,
            MEAN_SIZE
        );
    }

    /// Splitting a command line into words: a run of spaces separates words, a quoted run — single
    /// or double — stays one word, a backslash escapes the character after it, and an input of
    /// spaces alone yields no word at all.
    #[test]
    fn test_split_string() {
        assert_eq!(
            split_string_by_unquoted_spaces("hello world"),
            vec!["hello", "world"]
        );
        assert_eq!(
            split_string_by_unquoted_spaces("hello   world"),
            vec!["hello", "world"]
        );
        assert_eq!(
            split_string_by_unquoted_spaces(" \"hello world\" "),
            vec!["hello world"]
        );
        assert_eq!(
            split_string_by_unquoted_spaces(" 'hello world' "),
            vec!["hello world"]
        );
        assert_eq!(
            split_string_by_unquoted_spaces("hello \"big world\""),
            vec!["hello", "big world"]
        );
        assert_eq!(
            split_string_by_unquoted_spaces("'it\\'s a beautiful day'"),
            vec!["it's a beautiful day"]
        );
        assert_eq!(
            split_string_by_unquoted_spaces("\"this has \\\"escaped quotes\\\"\""),
            vec!["this has \"escaped quotes\""]
        );
        assert_eq!(
            split_string_by_unquoted_spaces("混合 \"日本語 の テスト\""),
            vec!["混合", "日本語 の テスト"]
        );
        assert_eq!(split_string_by_unquoted_spaces(""), Vec::<String>::new());
        assert_eq!(split_string_by_unquoted_spaces("   "), Vec::<String>::new());
    }

    /// Every capital opens a word of its own, so a run of capitals comes out as one-letter words,
    /// and a digit stays in the word it follows.
    #[test]
    fn test_upper_camel_to_lower_snake() {
        assert_eq!(upper_camel_to_lower_snake("HelloWorld"), "hello_world");
        assert_eq!(upper_camel_to_lower_snake("MyClass"), "my_class");
        assert_eq!(upper_camel_to_lower_snake("MyClass123"), "my_class123");
        assert_eq!(upper_camel_to_lower_snake("ABC"), "a_b_c");
        assert_eq!(upper_camel_to_lower_snake("Hello"), "hello");
        assert_eq!(upper_camel_to_lower_snake("A"), "a");
        assert_eq!(upper_camel_to_lower_snake("IOError"), "i_o_error");
        assert_eq!(upper_camel_to_lower_snake("HTTPServer"), "h_t_t_p_server");
        assert_eq!(upper_camel_to_lower_snake("I64"), "i64");
        assert_eq!(upper_camel_to_lower_snake("CUnsignedInt"), "c_unsigned_int");
    }

    /// Characters whose UTF-8 length and UTF-16 width differ — ASCII at one byte and one code unit,
    /// Japanese at three bytes and one, an emoji at four bytes and two — and a position at or past
    /// the end of the string, which lands on its length.
    #[test]
    fn test_utf16_pos_to_utf8_byte_pos() {
        // ASCII only
        assert_eq!(utf16_pos_to_utf8_byte_pos("hello", 0), 0);
        assert_eq!(utf16_pos_to_utf8_byte_pos("hello", 3), 3);
        assert_eq!(utf16_pos_to_utf8_byte_pos("hello", 5), 5);

        // Japanese characters (3 bytes in UTF-8, 1 code unit in UTF-16)
        assert_eq!(utf16_pos_to_utf8_byte_pos("こんにちは", 0), 0);
        assert_eq!(utf16_pos_to_utf8_byte_pos("こんにちは", 1), 3);
        assert_eq!(utf16_pos_to_utf8_byte_pos("こんにちは", 2), 6);

        // Emoji (4 bytes in UTF-8, 2 code units in UTF-16)
        assert_eq!(utf16_pos_to_utf8_byte_pos("😀", 0), 0);
        assert_eq!(utf16_pos_to_utf8_byte_pos("😀", 2), 4);
        assert_eq!(utf16_pos_to_utf8_byte_pos("a😀b", 0), 0);
        assert_eq!(utf16_pos_to_utf8_byte_pos("a😀b", 1), 1);
        assert_eq!(utf16_pos_to_utf8_byte_pos("a😀b", 3), 5);
        assert_eq!(utf16_pos_to_utf8_byte_pos("a😀b", 4), 6);
    }

    /// The count restarts at each line, so a column means the same in the first line and the last,
    /// and it runs ahead of the column wherever a character of the line takes two UTF-16 code
    /// units.
    #[test]
    fn test_char_pos_to_utf16_pos() {
        // ASCII only - single line
        assert_eq!(char_pos_to_utf16_pos("hello", 0, 0), 0);
        assert_eq!(char_pos_to_utf16_pos("hello", 0, 3), 3);
        assert_eq!(char_pos_to_utf16_pos("hello", 0, 5), 5);

        // ASCII only - multiple lines
        let multiline = "line1\nline2\nline3";
        assert_eq!(char_pos_to_utf16_pos(multiline, 0, 0), 0);
        assert_eq!(char_pos_to_utf16_pos(multiline, 0, 3), 3);
        assert_eq!(char_pos_to_utf16_pos(multiline, 1, 0), 0);
        assert_eq!(char_pos_to_utf16_pos(multiline, 1, 3), 3);
        assert_eq!(char_pos_to_utf16_pos(multiline, 2, 0), 0);
        assert_eq!(char_pos_to_utf16_pos(multiline, 2, 3), 3);

        // Japanese characters (1 character = 1 code unit in UTF-16)
        let japanese = "こんにちは\n世界";
        assert_eq!(char_pos_to_utf16_pos(japanese, 0, 0), 0);
        assert_eq!(char_pos_to_utf16_pos(japanese, 0, 2), 2);
        assert_eq!(char_pos_to_utf16_pos(japanese, 0, 5), 5);
        assert_eq!(char_pos_to_utf16_pos(japanese, 1, 0), 0);
        assert_eq!(char_pos_to_utf16_pos(japanese, 1, 2), 2);

        // Emoji (1 character = 2 code units in UTF-16)
        let emoji = "a😀b\nc😀d";
        assert_eq!(char_pos_to_utf16_pos(emoji, 0, 0), 0); // 'a'
        assert_eq!(char_pos_to_utf16_pos(emoji, 0, 1), 1); // before '😀'
        assert_eq!(char_pos_to_utf16_pos(emoji, 0, 2), 3); // after '😀', before 'b'
        assert_eq!(char_pos_to_utf16_pos(emoji, 0, 3), 4); // 'b'
        assert_eq!(char_pos_to_utf16_pos(emoji, 1, 0), 0); // 'c'
        assert_eq!(char_pos_to_utf16_pos(emoji, 1, 1), 1); // before '😀'
        assert_eq!(char_pos_to_utf16_pos(emoji, 1, 2), 3); // after '😀', before 'd'

        // Mixed content
        let mixed = "ASCII\nこんにちは\na😀b";
        assert_eq!(char_pos_to_utf16_pos(mixed, 0, 3), 3);
        assert_eq!(char_pos_to_utf16_pos(mixed, 1, 2), 2);
        assert_eq!(char_pos_to_utf16_pos(mixed, 2, 1), 1);
        assert_eq!(char_pos_to_utf16_pos(mixed, 2, 2), 3);
    }
}

/// The byte offset into `s` of the character standing at `utf16_pos`, a position counted in UTF-16
/// code units from the start of `s`. A position at or past the end of `s` gives `s.len()`.
///
/// # Examples
/// `utf16_pos_to_utf8_byte_pos("a😀b", 3)` is `5`: the emoji before `b` is two UTF-16 code
/// units wide and four UTF-8 bytes long.
pub fn utf16_pos_to_utf8_byte_pos(s: &str, utf16_pos: usize) -> usize {
    let mut utf16_count = 0;

    for (byte_idx, ch) in s.char_indices() {
        if utf16_count >= utf16_pos {
            return byte_idx;
        }
        utf16_count += ch.len_utf16();
    }

    // If we reach here, utf16_pos is at or beyond the end of the string
    s.len()
}

/// The offset in UTF-16 code units, from the start of line `line` of `source`, of the character
/// standing `char_col` characters into that line. Lines and characters are both counted from zero,
/// and a column past the end of the line gives the whole line's width.
///
/// # Examples
/// In `"a😀b"`, `char_pos_to_utf16_pos(source, 0, 2)` is `3`: the emoji before `b` is one
/// character and two UTF-16 code units.
pub fn char_pos_to_utf16_pos(source: &str, line: usize, char_col: usize) -> usize {
    let mut current_line = 0;
    let mut char_count = 0;
    let mut utf16_count = 0;

    for c in source.chars() {
        if c == '\n' {
            if current_line == line {
                // We've reached the end of the target line
                break;
            }
            current_line += 1;
            char_count = 0;
            utf16_count = 0;
            continue;
        }

        if current_line == line {
            if char_count >= char_col {
                break;
            }
            char_count += 1;
            utf16_count += c.len_utf16();
        }
    }

    utf16_count
}

/// Whether this platform can run a program the compiler built under valgrind. A valgrind setting
/// given on a platform without it is dropped with a warning.
pub fn platform_valgrind_supported() -> bool {
    env::consts::OS == "linux"
}

/// Whether this platform can build and run a program instrumented with ThreadSanitizer.
///
/// The instrumented program needs the sanitizer runtime that ships with clang, and the address
/// space layout its shadow memory is mapped into; this compiler arranges both on Linux.
pub fn platform_thread_sanitizer_supported() -> bool {
    env::consts::OS == "linux"
}
