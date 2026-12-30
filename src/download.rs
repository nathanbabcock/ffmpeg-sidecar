//! Utilities for downloading and unpacking FFmpeg binaries.

use anyhow::Result;

#[cfg(feature = "download_ffmpeg")]
use std::{
  path::{Path, PathBuf},
  time::Duration,
};

#[cfg(feature = "download_ffmpeg")]
fn keep_only_ffmpeg_from_env() -> bool {
  keep_only_ffmpeg_from_value(std::env::var("KEEP_ONLY_FFMPEG").ok().as_deref())
}

#[cfg(feature = "download_ffmpeg")]
fn keep_only_ffmpeg_from_value(value: Option<&str>) -> bool {
  value
    .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
    .unwrap_or(false)
}

/// The default directory name for unpacking a downloaded FFmpeg release archive.
pub const UNPACK_DIRNAME: &str = "ffmpeg_release_temp";

/// URL of a manifest file containing the latest published build of FFmpeg. The
/// correct URL for the target platform is baked in at compile time.
pub fn ffmpeg_manifest_url() -> Result<&'static str> {
  if cfg!(not(target_arch = "x86_64")) {
    anyhow::bail!("Downloads must be manually provided for non-x86_64 architectures");
  }

  if cfg!(target_os = "windows") {
    Ok("https://www.gyan.dev/ffmpeg/builds/release-version")
  } else if cfg!(target_os = "macos") {
    anyhow::bail!("MacOS builds have no manifest; the version is pinned in `ffmpeg_download_url`")
  } else if cfg!(target_os = "linux") {
    anyhow::bail!("Linux builds have no manifest; the version is pinned in `ffmpeg_download_url`")
  } else {
    anyhow::bail!("Unsupported platform")
  }
}

/// URL for the latest published FFmpeg release. The correct URL for the target
/// platform is baked in at compile time.
pub fn ffmpeg_download_url() -> Result<&'static str> {
  if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    Ok("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip")
  } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
    Ok("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip")
  } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Ok("https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n9.1-latest-linux64-gpl-9.1.tar.xz")
  } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Ok("https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n9.1-latest-linuxarm64-gpl-9.1.tar.xz")
  } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Ok("https://ffmpeg.martin-riedl.de/download/macos/amd64/1795212433_9.1/ffmpeg.zip")
  } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Ok("https://ffmpeg.martin-riedl.de/download/macos/arm64/1795207104_9.1/ffmpeg.zip")
  } else {
    anyhow::bail!("Unsupported platform; you can provide your own URL instead and call download_ffmpeg_package directly.")
  }
}

/// Check if FFmpeg is installed, and if it's not, download and unpack it.
/// Automatically selects the correct binaries for Windows, Linux, and MacOS.
/// The binaries will be placed in the same directory as the Rust executable.
///
/// If FFmpeg is already installed, the method exits early without downloading
/// anything.
///
/// Set the `KEEP_ONLY_FFMPEG` environment variable to `1` or `true` to skip
/// installing `ffplay` and `ffprobe`.
#[cfg(feature = "download_ffmpeg")]
pub fn auto_download() -> Result<()> {
  use crate::{command::ffmpeg_is_installed, paths::sidecar_dir};

  if ffmpeg_is_installed() {
    return Ok(());
  }

  let download_url = ffmpeg_download_url()?;
  let destination = sidecar_dir()?;
  let archive_path = download_ffmpeg_package(download_url, &destination)?;
  if keep_only_ffmpeg_from_env() {
    unpack_ffmpeg_without_extras(&archive_path, &destination)?;
  } else {
    unpack_ffmpeg(&archive_path, &destination)?;
  }

  if !ffmpeg_is_installed() {
    anyhow::bail!("FFmpeg failed to install, please install manually.");
  }

  Ok(())
}

pub enum FfmpegDownloadProgressEvent {
  Starting,
  Downloading {
    total_bytes: u64,
    downloaded_bytes: u64,
  },
  UnpackingArchive,
  Done,
}

/// Check if FFmpeg is installed, and if it's not, download and unpack it.
/// Automatically selects the correct binaries for Windows, Linux, and MacOS.
/// The binaries will be placed in the same directory as the Rust executable.
///
/// Provides progress tracking via callback.
///
/// If FFmpeg is already installed, the method exits early without downloading
/// anything.
///
/// Set the `KEEP_ONLY_FFMPEG` environment variable to `1` or `true` to skip
/// installing `ffplay` and `ffprobe`.
#[cfg(feature = "download_ffmpeg")]
pub fn auto_download_with_progress(
  progress_callback: impl Fn(FfmpegDownloadProgressEvent),
) -> Result<()> {
  use crate::{command::ffmpeg_is_installed, paths::sidecar_dir};

  if ffmpeg_is_installed() {
    return Ok(());
  }

  progress_callback(FfmpegDownloadProgressEvent::Starting);
  let download_url = ffmpeg_download_url()?;
  let destination = sidecar_dir()?;
  let archive_path = download_ffmpeg_package_with_progress(download_url, &destination, |e| progress_callback(e))?;
  progress_callback(FfmpegDownloadProgressEvent::UnpackingArchive);
  if keep_only_ffmpeg_from_env() {
    unpack_ffmpeg_without_extras(&archive_path, &destination)?;
  } else {
    unpack_ffmpeg(&archive_path, &destination)?;
  }
  progress_callback(FfmpegDownloadProgressEvent::Done);

  if !ffmpeg_is_installed() {
    anyhow::bail!("FFmpeg failed to install, please install manually.");
  }

  Ok(())
}

/// Parse the the MacOS version number from a JSON string manifest file.
///
/// Example input: <https://evermeet.cx/ffmpeg/info/ffmpeg/release>
///
/// No longer used internally since MacOS downloads moved off of evermeet.cx.
///
/// ```rust
/// use ffmpeg_sidecar::download::parse_macos_version;
/// let json_string = "{\"name\":\"ffmpeg\",\"type\":\"release\",\"version\":\"6.0\",...}";
/// let parsed = parse_macos_version(&json_string).unwrap();
/// assert_eq!(parsed, "6.0");
/// ```
pub fn parse_macos_version(version: &str) -> Option<String> {
  version
    .split("\"version\":")
    .nth(1)?
    .trim()
    .split('\"')
    .nth(1)
    .map(|s| s.to_string())
}

/// Parse the the Linux version number from a long manifest text file.
///
/// Example input: <https://johnvansickle.com/ffmpeg/release-readme.txt>
///
/// ```rust
/// use ffmpeg_sidecar::download::parse_linux_version;
/// let json_string = "build: ffmpeg-5.1.1-amd64-static.tar.xz\nversion: 5.1.1\n\ngcc: 8.3.0";
/// let parsed = parse_linux_version(&json_string).unwrap();
/// assert_eq!(parsed, "5.1.1");
/// ```
pub fn parse_linux_version(version: &str) -> Option<String> {
  version
    .split("version:")
    .nth(1)?
    .split_whitespace()
    .next()
    .map(|s| s.to_string())
}

/// How long to wait before each retry of a failed request.
#[cfg(feature = "download_ffmpeg")]
const RETRY_DELAYS: [Duration; 3] = [
  Duration::from_secs(1),
  Duration::from_secs(2),
  Duration::from_secs(4),
];

/// Whether a failed request might succeed if it's sent again. Permanent
/// failures, such as a 404 or an invalid certificate, are not worth retrying.
#[cfg(feature = "download_ffmpeg")]
fn is_transient_error(error: &ureq::Error) -> bool {
  use std::io::ErrorKind;

  match error {
    ureq::Error::StatusCode(status) => matches!(status, 408 | 429 | 500 | 502 | 503 | 504),
    ureq::Error::Io(error) => matches!(
      error.kind(),
      ErrorKind::ConnectionAborted
        | ErrorKind::ConnectionRefused
        | ErrorKind::ConnectionReset
        | ErrorKind::TimedOut
        | ErrorKind::UnexpectedEof
    ),
    ureq::Error::Timeout(_) | ureq::Error::ConnectionFailed => true,
    _ => false,
  }
}

/// Run a request, retrying after each of the given delays for as long as it
/// fails with a transient error.
#[cfg(feature = "download_ffmpeg")]
fn retry_request<T>(
  delays: &[Duration],
  mut request: impl FnMut() -> Result<T, ureq::Error>,
) -> Result<T, ureq::Error> {
  for delay in delays {
    match request() {
      Err(error) if is_transient_error(&error) => std::thread::sleep(*delay),
      result => return result,
    }
  }
  request()
}

/// Make a GET request, retrying if the server is temporarily unavailable.
#[cfg(feature = "download_ffmpeg")]
fn get_with_retries(url: &str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
  retry_request(&RETRY_DELAYS, || ureq::get(url).call())
}

/// Makes an HTTP request to obtain the latest version available online,
/// automatically choosing the correct URL for the current platform.
#[cfg(feature = "download_ffmpeg")]
pub fn check_latest_version() -> Result<String> {
  use anyhow::Context;

  // Mac Apple Silicon builds (Martin Riedl) are pinned; match the version in `ffmpeg_download_url`
  if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    return Ok("9.1".to_string());
  }

  // Mac Intel builds (Martin Riedl) are pinned too; match the version in `ffmpeg_download_url`
  if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    return Ok("9.1".to_string());
  }

  // Linux builds (BtbN) don't have a manifest URL either; match the pinned version in `ffmpeg_download_url`
  if cfg!(target_os = "linux") {
    return Ok("9.1".to_string());
  }

  let manifest_url = ffmpeg_manifest_url()?;
  let string = get_with_retries(manifest_url)
    .context("Failed to GET the latest ffmpeg version")?
    .body_mut()
    .read_to_string()
    .context("Failed to read response text")?;

  if cfg!(target_os = "windows") {
    Ok(string)
  } else {
    Err(anyhow::Error::msg("Unsupported platform"))
  }
}

/// Make an HTTP request to download an archive from the latest published release online.
///
/// Retries up to 3 times if the server is temporarily unavailable.
#[cfg(feature = "download_ffmpeg")]
pub fn download_ffmpeg_package(url: &str, download_dir: &Path) -> Result<PathBuf> {
  use anyhow::Context;
  use std::{fs::File, io::copy, path::Path};

  let filename = Path::new(url)
    .file_name()
    .context("Failed to get filename")?;

  let archive_path = download_dir.join(filename);

  let mut response = get_with_retries(url).context("Failed to download ffmpeg")?;

  let mut file =
    File::create(&archive_path).context("Failed to create file for ffmpeg download")?;

  copy(&mut response.body_mut().as_reader(), &mut file)
    .context("Failed to write ffmpeg download to file")?;

  Ok(archive_path)
}

/// Make an HTTP request to download an archive from the latest published release online with progress tracking.
///
/// Retries up to 3 times if the server is temporarily unavailable.
#[cfg(feature = "download_ffmpeg")]
pub fn download_ffmpeg_package_with_progress(
  url: &str,
  download_dir: &Path,
  progress_callback: impl Fn(FfmpegDownloadProgressEvent),
) -> Result<PathBuf> {
  use anyhow::Context;
  use std::{
    fs::File,
    io::{copy, Read},
    path::Path,
  };

  let filename = Path::new(url)
    .file_name()
    .context("Failed to get filename")?;

  let archive_path = download_dir.join(filename);

  let mut response = get_with_retries(url).context("Failed to download ffmpeg")?;

  let total_size = response
    .headers()
    .get("Content-Length")
    .and_then(|s| s.to_str().ok())
    .and_then(|s| s.parse::<u64>().ok())
    .unwrap_or(0);

  let mut file =
    File::create(&archive_path).context("Failed to create file for ffmpeg download")?;

  // Wrapper to track progress during io::copy
  struct ProgressReader<R, F> {
    inner: R,
    progress_callback: F,
    downloaded: u64,
    total: u64,
  }

  impl<R: Read, F: Fn(FfmpegDownloadProgressEvent)> Read for ProgressReader<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
      let n = self.inner.read(buf)?;
      self.downloaded += n as u64;
      (self.progress_callback)(FfmpegDownloadProgressEvent::Downloading {
        total_bytes: self.total,
        downloaded_bytes: self.downloaded,
      });
      Ok(n)
    }
  }

  let mut progress_reader = ProgressReader {
    inner: response.body_mut().as_reader(),
    progress_callback,
    downloaded: 0,
    total: total_size,
  };

  copy(&mut progress_reader, &mut file).context("Failed to write ffmpeg download to file")?;

  Ok(archive_path)
}

/// After downloading, unpacks the archive to a folder, moves the binaries to
/// their final location, and deletes the archive and temporary folder.
#[cfg(feature = "download_ffmpeg")]
pub fn unpack_ffmpeg(from_archive: &PathBuf, binary_folder: &Path) -> Result<()> {
  unpack_ffmpeg_internal(from_archive, binary_folder, false)
}

/// Variant of [`unpack_ffmpeg`] that only installs the main `ffmpeg` binary,
/// skipping `ffplay` and `ffprobe`.
#[cfg(feature = "download_ffmpeg")]
pub fn unpack_ffmpeg_without_extras(from_archive: &PathBuf, binary_folder: &Path) -> Result<()> {
  unpack_ffmpeg_internal(from_archive, binary_folder, true)
}

#[cfg(feature = "download_ffmpeg")]
fn unpack_ffmpeg_internal(
  from_archive: &PathBuf,
  binary_folder: &Path,
  keep_only_ffmpeg: bool,
) -> Result<()> {
  use anyhow::Context;
  use std::{
    fs::{create_dir_all, read_dir, remove_dir_all, remove_file, rename, File},
    path::Path,
  };

  let temp_dirname = UNPACK_DIRNAME;
  let temp_folder = binary_folder.join(temp_dirname);
  create_dir_all(&temp_folder)?;

  let file = File::open(from_archive).context("Failed to open archive file")?;

  #[cfg(target_os = "linux")]
  {
    // Extracts .tar.xz file
    let tar_xz = xz2::read::XzDecoder::new(file);
    let mut archive = tar::Archive::new(tar_xz);

    archive
      .unpack(&temp_folder)
      .context("Failed to unpack ffmpeg")?;
  }

  #[cfg(not(target_os = "linux"))]
  {
    // Extracts .zip file
    let mut archive = zip::ZipArchive::new(file).context("Failed to read ZIP archive")?;
    archive
      .extract(&temp_folder)
      .context("Failed to unpack ffmpeg")?;
  }

  // Move binaries
  let (ffmpeg, ffplay, ffprobe) = if cfg!(target_os = "windows") {
    let inner_folder = read_dir(&temp_folder)?
      .next()
      .context("Failed to get inner folder")??;
    (
      inner_folder.path().join("bin/ffmpeg.exe"),
      inner_folder.path().join("bin/ffplay.exe"),
      inner_folder.path().join("bin/ffprobe.exe"),
    )
  } else if cfg!(target_os = "linux") {
    let inner_folder = read_dir(&temp_folder)?
      .next()
      .context("Failed to get inner folder")??;
    (
      inner_folder.path().join("bin/ffmpeg"),
      inner_folder.path().join("bin/ffplay"),
      inner_folder.path().join("bin/ffprobe"),
    )
  } else if cfg!(target_os = "macos") {
    (
      temp_folder.join("ffmpeg"),
      temp_folder.join("ffplay"),  // <-- no ffplay on mac
      temp_folder.join("ffprobe"), // <-- no ffprobe on mac
    )
  } else {
    anyhow::bail!("Unsupported platform");
  };

  // Move binaries
  let move_bin = |path: &Path| {
    let file_name = binary_folder.join(
      path
        .file_name()
        .with_context(|| format!("Path {} does not have a file_name", path.to_string_lossy()))?,
    );
    rename(path, file_name)?;
    anyhow::Ok(())
  };

  move_bin(&ffmpeg)?;

  if !keep_only_ffmpeg && ffprobe.exists() {
    move_bin(&ffprobe)?;
  }

  if !keep_only_ffmpeg && ffplay.exists() {
    move_bin(&ffplay)?;
  }

  // Delete archive and unpacked files
  if temp_folder.exists() && temp_folder.is_dir() {
    remove_dir_all(&temp_folder)?;
  }

  if from_archive.exists() {
    remove_file(from_archive)?;
  }

  Ok(())
}

#[cfg(all(test, feature = "download_ffmpeg"))]
mod tests {
  use super::{is_transient_error, keep_only_ffmpeg_from_value, retry_request};
  use std::{io::ErrorKind, time::Duration};

  #[test]
  fn keep_only_ffmpeg_value_defaults_to_false() {
    assert!(!keep_only_ffmpeg_from_value(None));
  }

  #[test]
  fn keep_only_ffmpeg_value_accepts_true_values() {
    assert!(keep_only_ffmpeg_from_value(Some("true")));
    assert!(keep_only_ffmpeg_from_value(Some("TRUE")));
    assert!(keep_only_ffmpeg_from_value(Some("1")));
  }

  #[test]
  fn keep_only_ffmpeg_value_rejects_other_values() {
    assert!(!keep_only_ffmpeg_from_value(Some("false")));
    assert!(!keep_only_ffmpeg_from_value(Some("0")));
    assert!(!keep_only_ffmpeg_from_value(Some("yes")));
  }

  /// Runs a request that fails with `status` the first `failures` times.
  /// Returns the result and the number of attempts made.
  fn run_failing_request(status: u16, failures: usize) -> (Result<(), ureq::Error>, usize) {
    let mut attempts = 0;
    let result = retry_request(&[Duration::ZERO; 3], || {
      attempts += 1;
      if attempts <= failures {
        Err(ureq::Error::StatusCode(status))
      } else {
        Ok(())
      }
    });
    (result, attempts)
  }

  #[test]
  fn retry_recovers_from_transient_errors() {
    let (result, attempts) = run_failing_request(503, 2);
    assert!(result.is_ok());
    assert_eq!(attempts, 3);
  }

  #[test]
  fn retry_gives_up_after_last_delay() {
    let (result, attempts) = run_failing_request(503, usize::MAX);
    assert!(matches!(result, Err(ureq::Error::StatusCode(503))));
    assert_eq!(attempts, 4);
  }

  #[test]
  fn retry_skips_permanent_errors() {
    let (result, attempts) = run_failing_request(404, usize::MAX);
    assert!(matches!(result, Err(ureq::Error::StatusCode(404))));
    assert_eq!(attempts, 1);
  }

  #[test]
  fn only_dropped_connections_are_transient_io_errors() {
    let is_transient = |kind: ErrorKind| is_transient_error(&ureq::Error::Io(kind.into()));
    assert!(is_transient(ErrorKind::ConnectionReset));
    assert!(is_transient(ErrorKind::TimedOut));
    assert!(!is_transient(ErrorKind::InvalidData)); // e.g. an invalid certificate
  }
}
