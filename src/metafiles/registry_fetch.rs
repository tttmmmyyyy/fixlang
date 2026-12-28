//! Fetching a registry file over HTTP, with a copy kept in the cache directory of the user.
//!
//! The copy serves without a request for as long as the server allows, and stands in for the
//! registry file while the server cannot be reached or refuses to answer.

use crate::{
    error::Errors,
    hash::md5_hex,
    metafiles::registry_file::RegistryFile,
    misc::{retry_with_waits, warn_msg},
    project_fs::{remove_abandoned_temporary_files, replace_file, user_cache_dir},
};
use reqwest::{
    blocking::{Client, Response},
    header::{HeaderMap, CACHE_CONTROL, ETAG, IF_NONE_MATCH},
    StatusCode,
};
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// The waits before the second and later attempts of a fetch that failed on the side of the server.
const FETCH_RETRY_WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

/// The longest a copy serves without a request, however long the server allows. A project newly
/// added to a registry stays unseen for up to this long.
const LONGEST_FRESH_TIME: Duration = Duration::from_secs(60 * 60);

/// A registry file as it was fetched, in the form it is saved in.
#[derive(Serialize, Deserialize)]
struct SavedCopy {
    /// The text of the registry file.
    content: String,
    /// The `ETag` the server gave the text, sent back to ask whether the text has changed.
    etag: Option<String>,
    /// When the server last gave the text, or said that it had not changed.
    confirmed_at: SystemTime,
    /// How long after `confirmed_at` the copy serves without a request.
    fresh_time: Duration,
}

impl SavedCopy {
    /// The time since `confirmed_at`, or `None` where the clock has been set back behind it.
    fn age(&self) -> Option<Duration> {
        self.confirmed_at.elapsed().ok()
    }

    /// Whether the copy serves without a request.
    fn is_fresh(&self) -> bool {
        self.age().is_some_and(|age| age < self.fresh_time)
    }
}

/// Why a registry file could not be fetched.
enum FetchFailure {
    /// The server answered with this status, which carries no registry file.
    Status(StatusCode),
    /// The exchange with the server broke, as it does without a network.
    Connection(reqwest::Error),
    /// The server answered with a text that is not a registry file, such as the sign-in page of a
    /// wireless network. The string says where the text is wrong.
    NotRegistryFile(String),
}

impl From<reqwest::Error> for FetchFailure {
    /// The failure `error` makes. The URL is taken out of it, since each message names the URL
    /// itself.
    fn from(error: reqwest::Error) -> FetchFailure {
        FetchFailure::Connection(error.without_url())
    }
}

impl FetchFailure {
    /// The reason, as a phrase that reads after "Failed to fetch ...: ".
    fn reason(&self) -> String {
        match self {
            FetchFailure::Status(status) => format!("the server answered \"{}\"", status),
            FetchFailure::Connection(error) => {
                // `reqwest` keeps the cause, such as a refused connection, in the sources of the
                // error.
                let mut reason = error.to_string();
                let mut source = error.source();
                while let Some(cause) = source {
                    let text = cause.to_string();
                    // A cause may repeat the text of the error it makes.
                    if !reason.ends_with(&text) {
                        reason += &format!(": {}", text);
                    }
                    source = cause.source();
                }
                reason
            }
            FetchFailure::NotRegistryFile(error) => {
                format!(
                    "the server answered with a text that cannot be parsed as a registry file ({})",
                    error
                )
            }
        }
    }

    /// The error reported where no copy can stand in for the registry file at `url`.
    fn to_errors(&self, url: &str) -> Errors {
        let mut msg = format!(
            "Failed to fetch the registry file \"{}\": {}.",
            url,
            self.reason()
        );
        if matches!(self, FetchFailure::Status(StatusCode::TOO_MANY_REQUESTS)) {
            msg += "\nhint: The server limits how often it can be accessed. Wait a while and try again.";
        }
        Errors::from_msg(msg)
    }
}

/// The registry file at `url`: the saved copy while it is fresh, and otherwise what the server
/// gives. Where the server gives none, the saved copy is used with a warning, and the failure is
/// reported only where there is no copy.
pub fn fetch_registry_file(url: &str) -> Result<RegistryFile, Errors> {
    let copy_path = saved_copy_path(url);
    // A copy that cannot be read or parsed, as one written by another version of fix may be, counts
    // as none.
    let saved = copy_path.as_ref().and_then(|path| {
        let copy: SavedCopy = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
        let registry = RegistryFile::parse(&copy.content).ok()?;
        Some((copy, registry))
    });
    if let Some((copy, registry)) = &saved {
        if copy.is_fresh() {
            return Ok(registry.clone());
        }
    }

    match fetch(url, saved.as_ref()) {
        Ok((copy, registry)) => {
            // A text listing no project may be an answer that lost its body, and saving it would
            // drop the good copy.
            if let Some(path) = copy_path.filter(|_| !registry.projects.is_empty()) {
                save_copy(&path, &copy);
            }
            Ok(registry)
        }
        Err(failure) => {
            let Some((copy, registry)) = saved else {
                return Err(failure.to_errors(url));
            };
            let age = match copy.age() {
                Some(age) => format!(" from {} ago", age_text(age)),
                None => String::new(),
            };
            warn_msg(&format!(
                "Failed to fetch the registry file \"{}\": {}. Using the saved copy{}, which may be out of date.",
                url,
                failure.reason(),
                age
            ));
            Ok(registry)
        }
    }
}

/// Asks the server for the registry file at `url`. Where `saved` is given, the server may answer
/// that it has not changed, and `saved` is then returned as confirmed now.
fn fetch(
    url: &str,
    saved: Option<&(SavedCopy, RegistryFile)>,
) -> Result<(SavedCopy, RegistryFile), FetchFailure> {
    let etag = saved.and_then(|(copy, _)| copy.etag.as_deref());
    let response = retry_with_waits(
        &FETCH_RETRY_WAITS,
        &format!("fetch the registry file \"{}\"", url),
        || request(url, etag),
        |failure| match failure {
            FetchFailure::Status(status) if status.is_server_error() => Some(failure.reason()),
            _ => None,
        },
    )?;

    let confirmed_at = SystemTime::now();
    let fresh_time = fresh_time(response.headers());
    if response.status() == StatusCode::NOT_MODIFIED {
        let (copy, registry) =
            saved.expect("`request` accepts a 304 only where it sent the ETag of a saved copy");
        let copy = SavedCopy {
            content: copy.content.clone(),
            etag: copy.etag.clone(),
            confirmed_at,
            fresh_time,
        };
        return Ok((copy, registry.clone()));
    }

    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|etag| etag.to_str().ok())
        .map(str::to_string);
    let content = response.text()?;
    let registry = RegistryFile::parse(&content).map_err(FetchFailure::NotRegistryFile)?;
    let copy = SavedCopy {
        content,
        etag,
        confirmed_at,
        fresh_time,
    };
    Ok((copy, registry))
}

/// Sends one request for `url`, and returns the response if it is a successful one, or says that the
/// registry file `etag` names has not changed.
fn request(url: &str, etag: Option<&str>) -> Result<Response, FetchFailure> {
    let client = Client::builder().build()?;
    let mut request = client.get(url);
    if let Some(etag) = etag {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let response = request.send()?;
    let status = response.status();
    let not_modified = status == StatusCode::NOT_MODIFIED && etag.is_some();
    if status.is_success() || not_modified {
        Ok(response)
    } else {
        Err(FetchFailure::Status(status))
    }
}

/// How long the server allows an answer with `headers` to be used without asking again, up to
/// `LONGEST_FRESH_TIME`. It is zero where the headers do not say. A copy of zero fresh time still
/// stands in for a fetch that fails.
///
/// # Examples
///
/// `Cache-Control: max-age=300` gives 300 seconds, and `Cache-Control: no-cache` gives zero.
fn fresh_time(headers: &HeaderMap) -> Duration {
    let directives: Vec<String> = headers
        .get_all(CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|directive| directive.trim().to_ascii_lowercase())
        .collect();
    if directives
        .iter()
        .any(|d| d == "no-cache" || d == "no-store")
    {
        return Duration::ZERO;
    }
    directives
        .iter()
        .find_map(|directive| directive.strip_prefix("max-age=")?.parse().ok())
        .map_or(Duration::ZERO, Duration::from_secs)
        .min(LONGEST_FRESH_TIME)
}

/// Where the copy of the registry file at `url` is saved, or `None` where the user has no cache
/// directory.
fn saved_copy_path(url: &str) -> Option<PathBuf> {
    let name = format!("{}.json", md5_hex(url));
    Some(user_cache_dir()?.join("registry").join(name))
}

/// Writes `copy` at `path`. A failure is ignored, since the registry file itself is at hand and
/// the next run fetches it again.
fn save_copy(path: &Path, copy: &SavedCopy) {
    let (Some(dir), Ok(text)) = (path.parent(), serde_json::to_string(copy)) else {
        return;
    };
    if fs::create_dir_all(dir).is_ok() {
        remove_abandoned_temporary_files(dir);
        let _ = replace_file(path, |tmp_path| fs::write(tmp_path, text));
    }
}

/// `age` in the largest unit that it fills, rounded down.
///
/// # Examples
///
/// 90 seconds give `1 minute`, and 50 hours give `2 days`.
fn age_text(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "less than a minute".to_string(),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{} {}{}", count, unit, if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::fresh_time;
    use reqwest::header::{HeaderMap, HeaderValue, CACHE_CONTROL};
    use std::time::Duration;

    /// The time a copy serves without a request is what `max-age` says, up to one hour, and zero
    /// where the server asks to be consulted each time or says nothing.
    #[test]
    fn test_fresh_time_follows_cache_control_up_to_an_hour() {
        for (value, seconds) in [
            ("max-age=300", 300),
            ("public, Max-Age=300", 300),
            ("max-age=31536000", 3600),
            ("max-age=300, no-cache", 0),
            ("no-store", 0),
            ("public", 0),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(CACHE_CONTROL, HeaderValue::from_static(value));
            assert_eq!(
                fresh_time(&headers),
                Duration::from_secs(seconds),
                "{}",
                value
            );
        }
        assert_eq!(fresh_time(&HeaderMap::new()), Duration::ZERO);
    }
}
