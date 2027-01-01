//! Internal methods for parsing FFmpeg CLI log output.

use std::io::{BufReader, Read};

use crate::{
  comma_iter::CommaIter,
  event::{
    AudioStream, FfmpegConfiguration, FfmpegDuration, FfmpegEvent, FfmpegInput, FfmpegOutput,
    FfmpegProgress, FfmpegVersion, LogLevel, Stream, StreamTypeSpecificData, VideoStream,
  },
  read_until_any::read_until_any,
};
use crate::ffmpeg_time_duration::FfmpegTimeDuration;

#[derive(Debug, Clone, PartialEq)]
enum LogSection {
  Input(u32),
  Output(u32),
  StreamMapping,
  Other,
}

pub struct FfmpegLogParser<R: Read> {
  reader: BufReader<R>,
  cur_section: LogSection,
}

impl<R: Read> FfmpegLogParser<R> {
  /// Consume lines from the inner reader until obtaining a completed
  /// `FfmpegEvent`, returning it.
  ///
  /// Typically this consumes a single line, but in the case of multi-line
  /// input/output stream specifications, nested method calls will consume
  /// additional lines until the entire vector of Inputs/Outputs is parsed.
  ///
  /// Line endings can be marked by three possible delimiters:
  /// - `\n` (MacOS),
  /// - `\r\n` (Windows)
  /// - `\r` (Windows, progress updates which overwrite the previous line)
  pub fn parse_next_event(&mut self) -> anyhow::Result<FfmpegEvent> {
    let mut buf = Vec::<u8>::new();
    let bytes_read = read_until_any(&mut self.reader, b"\r\n", &mut buf);
    let line_cow = String::from_utf8_lossy(buf.as_slice());
    let line = line_cow.trim();
    let raw_log_message = line.to_string();
    match bytes_read? {
      0 => Ok(FfmpegEvent::LogEOF),
      _ => {
        // Track log section
        if let Some(input_number) = try_parse_input(line) {
          self.cur_section = LogSection::Input(input_number);
          return Ok(FfmpegEvent::ParsedInput(FfmpegInput {
            index: input_number,
            duration: None,
            raw_log_message,
          }));
        } else if let Some(output) = try_parse_output(line) {
          self.cur_section = LogSection::Output(output.index);
          return Ok(FfmpegEvent::ParsedOutput(output));
        } else if line.contains("Stream mapping:") {
          self.cur_section = LogSection::StreamMapping;
        }

        // Parse
        if let Some(version) = try_parse_version(line) {
          Ok(FfmpegEvent::ParsedVersion(FfmpegVersion {
            version,
            raw_log_message,
          }))
        } else if let Some(configuration) = try_parse_configuration(line) {
          Ok(FfmpegEvent::ParsedConfiguration(FfmpegConfiguration {
            configuration,
            raw_log_message,
          }))
        } else if let Some(duration) = try_parse_duration(line) {
          match self.cur_section {
            LogSection::Input(input_index) => Ok(FfmpegEvent::ParsedDuration(FfmpegDuration {
              input_index,
              duration,
              raw_log_message,
            })),
            _ => Ok(FfmpegEvent::Log(LogLevel::Info, line.to_string())),
          }
        } else if self.cur_section == LogSection::StreamMapping && line.contains("  Stream #") {
          Ok(FfmpegEvent::ParsedStreamMapping(line.to_string()))
        } else if let Some(stream) = try_parse_stream(line) {
          match self.cur_section {
            LogSection::Input(_) => Ok(FfmpegEvent::ParsedInputStream(stream)),
            LogSection::Output(_) => Ok(FfmpegEvent::ParsedOutputStream(stream)),
            LogSection::Other | LogSection::StreamMapping => Err(anyhow::Error::msg(format!(
              "Unexpected stream specification: {line}"
            ))),
          }
        } else if let Some(progress) = try_parse_progress(line) {
          self.cur_section = LogSection::Other;
          Ok(FfmpegEvent::Progress(progress))
        } else if line.contains("[info]") {
          Ok(FfmpegEvent::Log(LogLevel::Info, line.to_string()))
        } else if line.contains("[warning]") {
          Ok(FfmpegEvent::Log(LogLevel::Warning, line.to_string()))
        } else if line.contains("[error]") {
          Ok(FfmpegEvent::Log(LogLevel::Error, line.to_string()))
        } else if line.contains("[fatal]") {
          Ok(FfmpegEvent::Log(LogLevel::Fatal, line.to_string()))
        } else {
          Ok(FfmpegEvent::Log(LogLevel::Unknown, line.to_string()))
        }
      }
    }
  }

  pub fn new(inner: R) -> Self {
    Self {
      reader: BufReader::new(inner),
      cur_section: LogSection::Other,
    }
  }
}

/// Parses the ffmpeg version string from the stderr stream,
/// typically the very first line of output:
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_version;
///
/// let line = "[info] ffmpeg version 2023-01-18-git-ba36e6ed52-full_build-www.gyan.dev Copyright (c) 2000-2023 the FFmpeg developers\n";
///
/// let version = try_parse_version(line).unwrap();
///
/// assert!(version == "2023-01-18-git-ba36e6ed52-full_build-www.gyan.dev");
/// ```
pub fn try_parse_version(string: &str) -> Option<String> {
  string
    .strip_prefix("[info]")
    .unwrap_or(string)
    .trim()
    .strip_prefix("ffmpeg version ")?
    .split_whitespace()
    .next()
    .map(|s| s.to_string())
}

/// Parses the list of configuration flags ffmpeg was built with.
/// Typically the second line of log output.
///
/// ## Example:
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_configuration;
///
/// let line = "[info]   configuration: --enable-gpl --enable-version3 --enable-static\n";
/// // Typically much longer, 20-30+ flags
///
/// let version = try_parse_configuration(line).unwrap();
///
/// assert!(version.len() == 3);
/// assert!(version[0] == "--enable-gpl");
/// assert!(version[1] == "--enable-version3");
/// assert!(version[2] == "--enable-static");
/// ```
///
pub fn try_parse_configuration(string: &str) -> Option<Vec<String>> {
  string
    .strip_prefix("[info]")
    .unwrap_or(string)
    .trim()
    .strip_prefix("configuration: ")
    .map(|s| s.split_whitespace().map(|s| s.to_string()).collect())
}

/// Parse an input section like the following, extracting the index of the input:
///
/// ## Example:
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_input;
/// let line = "[info] Input #0, lavfi, from 'testsrc=duration=5':\n";
/// let input = try_parse_input(line);
/// assert!(input == Some(0));
/// ```
///
pub fn try_parse_input(string: &str) -> Option<u32> {
  string
    .strip_prefix("[info]")
    .unwrap_or(string)
    .trim()
    .strip_prefix("Input #")?
    .split_whitespace()
    .next()
    .and_then(|s| s.split(',').next())
    .and_then(|s| s.parse::<u32>().ok())
}

/// ## Example:
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_duration;
/// let line = "[info]   Duration: 00:00:05.00, start: 0.000000, bitrate: 16 kb/s, start: 0.000000, bitrate: N/A\n";
/// let duration = try_parse_duration(line);
/// println!("{:?}", duration);
/// assert!(duration == Some(5.0));
/// ```
///
/// ### Unknown duration
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_duration;
/// let line = "[info]   Duration: N/A, start: 0.000000, bitrate: N/A\n";
/// let duration = try_parse_duration(line);
/// assert!(duration == None);
/// ```
pub fn try_parse_duration(string: &str) -> Option<f64> {
  string
    .strip_prefix("[info]")
    .unwrap_or(string)
    .trim()
    .strip_prefix("Duration:")?
    .trim()
    .split(',')
    .next()
    .and_then(FfmpegTimeDuration::from_str)
    .map(FfmpegTimeDuration::as_seconds)
}

/// Parse an output section like the following, extracting the index of the input:
///
/// ## Example:
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_output;
/// use ffmpeg_sidecar::event::FfmpegOutput;
/// let line = "[info] Output #0, mp4, to 'test.mp4':\n";
/// let output = try_parse_output(line);
/// assert!(output == Some(FfmpegOutput {
///   index: 0,
///   to: "test.mp4".to_string(),
///   raw_log_message: line.to_string(),
/// }));
/// ```
///
pub fn try_parse_output(mut string: &str) -> Option<FfmpegOutput> {
  let raw_log_message = string.to_string();

  string = string
    .strip_prefix("[info]")
    .unwrap_or(string)
    .trim()
    .strip_prefix("Output #")?;

  let index = string
    .split_whitespace()
    .next()
    .and_then(|s| s.split(',').next())
    .and_then(|s| s.parse::<u32>().ok())?;

  let to = string
    .split(" to '")
    .nth(1)?
    .split('\'')
    .next()?
    .to_string();

  Some(FfmpegOutput {
    index,
    to,
    raw_log_message,
  })
}

/// Parses a line that represents a stream.
///
/// ## Examples
///
/// ### Video
///
/// #### Input stream
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #0:0: Video: wrapped_avframe, rgb24, 320x240 [SAR 1:1 DAR 4:3], 25 fps, 25 tbr, 25 tbn\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "wrapped_avframe");
/// assert!(stream.language == "");
/// assert!(stream.parent_index == 0);
/// assert!(stream.stream_index == 0);
/// assert!(stream.is_video());
/// let video_data = stream.video_data().unwrap();
/// assert!(video_data.pix_fmt == "rgb24");
/// assert!(video_data.width == 320);
/// assert!(video_data.height == 240);
/// assert!(video_data.fps == 25.0);
///  ```
///
///  #### Output stream
///
///  ```rust
///  use ffmpeg_sidecar::log_parser::try_parse_stream;
///  let line = "[info]   Stream #1:5(eng): Video: h264 (avc1 / 0x31637661), yuv444p(tv, progressive), 320x240 [SAR 1:1 DAR 4:3], q=2-31, 25 fps, 12800 tbn\n";
///  let stream = try_parse_stream(line).unwrap();
///  assert!(stream.format == "h264");
///  assert!(stream.language == "eng");
///  assert!(stream.parent_index == 1);
///  assert!(stream.stream_index == 5);
///  assert!(stream.is_video());
///  let video_data = stream.video_data().unwrap();
///  assert!(video_data.pix_fmt == "yuv444p");
///  assert!(video_data.width == 320);
///  assert!(video_data.height == 240);
///  assert!(video_data.fps == 25.0);
///  ```
///
/// ### Audio
///
/// #### Input Stream
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #0:1(eng): Audio: opus, 48000 Hz, stereo, fltp (default)\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "opus");
/// assert!(stream.language == "eng");
/// assert!(stream.parent_index == 0);
/// assert!(stream.stream_index == 1);
/// assert!(stream.is_audio());
/// let audio_data = stream.audio_data().unwrap();
/// assert!(audio_data.sample_rate == 48000);
/// assert!(audio_data.channels == "stereo");
/// ```
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #3:10(ger): Audio: dts (DTS-HD MA), 48000 Hz, 7.1, s32p (24 bit)\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "dts");
/// assert!(stream.language == "ger");
/// assert!(stream.parent_index == 3);
/// assert!(stream.stream_index == 10);
/// assert!(stream.is_audio());
/// let audio_data = stream.audio_data().unwrap();
/// assert!(audio_data.sample_rate == 48000);
/// assert!(audio_data.channels == "7.1");
/// ```
///
/// ### Output stream
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #10:1: Audio: mp2, 44100 Hz, mono, s16, 384 kb/s\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "mp2");
/// assert!(stream.language == "");
/// assert!(stream.parent_index == 10);
/// assert!(stream.stream_index == 1);
/// assert!(stream.is_audio());
/// let audio_data = stream.audio_data().unwrap();
/// assert!(audio_data.sample_rate == 44100);
/// assert!(audio_data.channels == "mono");
/// ```
///
/// ### Subtitle
///
/// #### Input Stream
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #0:4(eng): Subtitle: ass (default) (forced)\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "ass");
/// assert!(stream.language == "eng");
/// assert!(stream.parent_index == 0);
/// assert!(stream.stream_index == 4);
/// assert!(stream.is_subtitle());
/// ```
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #0:13(dut): Subtitle: hdmv_pgs_subtitle, 1920x1080\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "hdmv_pgs_subtitle");
/// assert!(stream.language == "dut");
/// assert!(stream.parent_index == 0);
/// assert!(stream.stream_index == 13);
/// assert!(stream.is_subtitle());
/// ```
/// ### Other
///
/// #### Input Stream
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #0:2(und): Data: none (rtp  / 0x20707472), 53 kb/s (default)\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "none");
/// assert!(stream.language == "und");
/// assert!(stream.parent_index == 0);
/// assert!(stream.stream_index == 2);
/// assert!(stream.is_other());
/// ```
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_stream;
/// let line = "[info]   Stream #0:2[0x3](eng): Data: bin_data (text / 0x74786574)\n";
/// let stream = try_parse_stream(line).unwrap();
/// assert!(stream.format == "bin_data");
/// assert!(stream.language == "eng");
/// assert!(stream.parent_index == 0);
/// assert!(stream.stream_index == 2);
/// assert!(stream.is_other());
/// ```
pub fn try_parse_stream(string: &str) -> Option<Stream> {
  let raw_log_message = string.to_string();

  let string = string
    .strip_prefix("[info]")
    .unwrap_or(string)
    .trim()
    .strip_prefix("Stream #")?;
  let mut comma_iter = CommaIter::new(string);
  let mut colon_iter = comma_iter.next()?.split(':');

  let parent_index = colon_iter.next()?.parse::<u32>().ok()?;

  // Here handle pattern such as `2[0x3](eng)`
  let indices_and_maybe_language = colon_iter
    .next()?
    // Remove everything inside and including square brackets
    .split(['[', ']'])
    .step_by(2)
    .collect::<String>();
  let mut parenthesis_iter = indices_and_maybe_language.split('(');
  let stream_index = parenthesis_iter.next()?.trim().parse::<u32>().ok()?;
  let language = parenthesis_iter.next().map_or("".to_string(), |lang| {
    lang.trim_end_matches(')').to_string()
  });

  // Here handle pattern such as `Video: av1 (Main)`
  let stream_type = colon_iter.next()?.trim();
  let format = colon_iter
    .next()?
    .trim()
    .split(&[' ', '(']) // trim trailing junk like `(Main)`
    .next()?
    .to_string();

  // For audio and video handle remaining string in specialized functions.
  let type_specific_data: StreamTypeSpecificData = match stream_type {
    "Audio" => try_parse_audio_stream(comma_iter)?,
    "Subtitle" => StreamTypeSpecificData::Subtitle(),
    "Video" => try_parse_video_stream(comma_iter)?,
    _ => StreamTypeSpecificData::Other(),
  };

  Some(Stream {
    format,
    language,
    parent_index,
    stream_index,
    raw_log_message,
    type_specific_data,
  })
}

/// Parses the log output part that is specific to audio streams.
fn try_parse_audio_stream(mut comma_iter: CommaIter) -> Option<StreamTypeSpecificData> {
  let sample_rate = comma_iter
    .next()?
    .split_whitespace()
    .next()?
    .parse::<u32>()
    .ok()?;

  let channels = comma_iter.next()?.trim().to_string();

  Some(StreamTypeSpecificData::Audio(AudioStream {
    sample_rate,
    channels,
  }))
}

/// Parses the log output part that is specific to video streams.
fn try_parse_video_stream(mut comma_iter: CommaIter) -> Option<StreamTypeSpecificData> {
  let pix_fmt = comma_iter
    .next()?
    .trim()
    .split(&[' ', '(']) // trim trailing junk like "(tv, progressive)"
    .next()?
    .to_string();

  let dims = comma_iter.next()?.split_whitespace().next()?;
  let mut dims_iter = dims.split('x');
  let width = dims_iter.next()?.parse::<u32>().ok()?;
  let height = dims_iter.next()?.parse::<u32>().ok()?;

  // FPS does not have to be the next part, so we search the remaining parts for it. Cover art often
  // has no `fps`, only a `tbr`. An unknown rate must not discard the stream, because the metadata is
  // only complete (and stdout only read) once every output stream has been parsed.
  let parts: Vec<&str> = comma_iter.map(str::trim).collect();
  let find_rate = |unit: &str| {
    parts
      .iter()
      .find_map(|part| part.strip_suffix(unit))
      .and_then(parse_rate)
  };
  let fps = find_rate(" fps")
    .or_else(|| find_rate(" tbr"))
    .unwrap_or(0.0);

  Some(StreamTypeSpecificData::Video(VideoStream {
    pix_fmt,
    width,
    height,
    fps,
  }))
}

/// Parses a rate like `25`, `29.97` or `90k`. FFmpeg shortens multiples of 1000 to a `k` suffix.
fn parse_rate(string: &str) -> Option<f32> {
  match string.strip_suffix('k') {
    Some(thousands) => thousands.parse::<f32>().ok().map(|rate| rate * 1000.0),
    None => string.parse().ok(),
  }
}

/// Parse a progress update line from ffmpeg.
/// For audio-only progress events, the `frame`, `fps`, and `q` fields will be `0`.
///
/// ## Example
/// ```rust
/// use ffmpeg_sidecar::log_parser::try_parse_progress;
/// let line = "[info] frame= 1996 fps=1984 q=-1.0 Lsize=     372kB time=00:01:19.72 bitrate=  38.2kbits/s speed=79.2x\n";
/// let progress = try_parse_progress(line).unwrap();
/// assert!(progress.frame == 1996);
/// assert!(progress.fps == 1984.0);
/// assert!(progress.q == -1.0);
/// assert!(progress.size_kb == 372);
/// assert!(progress.time == "00:01:19.72");
/// assert!(progress.bitrate_kbps == 38.2);
/// assert!(progress.speed == 79.2);
/// ```
pub fn try_parse_progress(mut string: &str) -> Option<FfmpegProgress> {
  let raw_log_message = string.to_string();

  string = string.strip_prefix("[info]").unwrap_or(string).trim();

  let frame = string
    .split("frame=")
    .nth(1)
    .and_then(|s| s.split_whitespace().next())
    .and_then(|s| s.parse::<u32>().ok())
    .unwrap_or(0);
  let fps = string
    .split("fps=")
    .nth(1)
    .and_then(|s| s.split_whitespace().next())
    .and_then(|s| s.parse::<f32>().ok())
    .unwrap_or(0.0);
  let q = string
    .split("q=")
    .nth(1)
    .and_then(|s| s.split_whitespace().next())
    .and_then(|s| s.parse::<f32>().ok())
    .unwrap_or(0.0);
  let size_kb = string
    .split("size=") // captures "Lsize=" AND "size="
    .nth(1)?
    .split_whitespace()
    .next()
    .map(|s| s.trim())
    .and_then(|s| {
      s.strip_suffix("KiB") // FFmpeg v7.0 and later
        .or_else(|| s.strip_suffix("kB")) // FFmpeg v6.0 and prior
        .or_else(|| s.ends_with("N/A").then_some("0")) // handles "N/A"
    })?
    .parse::<u32>()
    .ok()?;
  let time = string
    .split("time=")
    .nth(1)?
    .split_whitespace()
    .next()?
    .to_string();
  let bitrate_kbps = string
    .split("bitrate=")
    .nth(1)?
    .split_whitespace()
    .next()?
    .trim()
    .replace("kbits/s", "")
    .parse::<f32>()
    .unwrap_or(0.0); // handles "N/A"
  let speed = string
    .split("speed=")
    .nth(1)?
    .split_whitespace()
    .next()?
    .strip_suffix('x')
    .map(|s| s.parse::<f32>().unwrap_or(0.0))
    .unwrap_or(0.0);

  Some(FfmpegProgress {
    frame,
    fps,
    q,
    size_kb,
    time,
    bitrate_kbps,
    speed,
    raw_log_message,
  })
}

/// Parse a time string in the format `HOURS:MM:SS.MILLISECONDS` into a number of seconds.
///
/// <https://trac.ffmpeg.org/wiki/Seeking#Timeunitsyntax>
///
/// ## Examples
///
/// ```rust
/// use ffmpeg_sidecar::log_parser::parse_time_str;
/// assert!(parse_time_str("00:00:00.00") == Some(0.0));
/// assert!(parse_time_str("5") == Some(5.0));
/// assert!(parse_time_str("0.123") == Some(0.123));
/// assert!(parse_time_str("1:00.0") == Some(60.0));
/// assert!(parse_time_str("1:01.0") == Some(61.0));
/// assert!(parse_time_str("1:01:01.123") == Some(3661.123));
/// assert!(parse_time_str("N/A") == None);
/// ```
pub fn parse_time_str(str: &str) -> Option<f64> {
  FfmpegTimeDuration::from_str(str).map(FfmpegTimeDuration::as_seconds)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{command::BackgroundCommand, paths::ffmpeg_path};
  use std::{
    io::{Cursor, Seek, SeekFrom, Write},
    process::{Command, Stdio},
  };

  #[test]
  fn test_parse_version() {
    let cmd = Command::new(ffmpeg_path())
      .create_no_window()
      .arg("-version")
      .stdout(Stdio::piped())
      // ⚠ notice that ffmpeg emits on stdout when `-version` or `-help` is passed!
      .spawn()
      .unwrap();

    let stdout = cmd.stdout.unwrap();
    let mut parser = FfmpegLogParser::new(stdout);
    while let Ok(event) = parser.parse_next_event() {
      if let FfmpegEvent::ParsedVersion(_) = event {
        return;
      }
    }
    panic!() // should have found a version
  }

  #[test]
  fn test_parse_configuration() {
    let cmd = Command::new(ffmpeg_path())
      .create_no_window()
      .arg("-version")
      .stdout(Stdio::piped())
      // ⚠ notice that ffmpeg emits on stdout when `-version` or `-help` is passed!
      .spawn()
      .unwrap();

    let stdout = cmd.stdout.unwrap();
    let mut parser = FfmpegLogParser::new(stdout);
    while let Ok(event) = parser.parse_next_event() {
      if let FfmpegEvent::ParsedConfiguration(_) = event {
        return;
      }
    }
    panic!() // should have found a configuration
  }

  /// Test case from https://github.com/nathanbabcock/ffmpeg-sidecar/issues/2#issue-1606661255
  #[test]
  fn test_macos_line_endings() {
    let stdout_str = "[info] ffmpeg version N-109875-geabc304d12-tessus  https://evermeet.cx/ffmpeg/  Copyright (c) 2000-2023 the FFmpeg developers\n[info]   built with Apple clang version 11.0.0 (clang-1100.0.33.17)\n[info]   configuration: --cc=/usr/bin/clang --prefix=/opt/ffmpeg --extra-version=tessus --enable-avisynth --enable-fontconfig --enable-gpl --enable-libaom --enable-libass --enable-libbluray --enable-libdav1d --enable-libfreetype --enable-libgsm --enable-libmodplug --enable-libmp3lame --enable-libmysofa --enable-libopencore-amrnb --enable-libopencore-amrwb --enable-libopenh264 --enable-libopenjpeg --enable-libopus --enable-librubberband --enable-libshine --enable-libsnappy --enable-libsoxr --enable-libspeex --enable-libtheora --enable-libtwolame --enable-libvidstab --enable-libvmaf --enable-libvo-amrwbenc --enable-libvorbis --enable-libvpx --enable-libwebp --enable-libx264 --enable-libx265 --enable-libxavs --enable-libxvid --enable-libzimg --enable-libzmq --enable-libzvbi --enable-version3 --pkg-config-flags=--static --disable-ffplay\n[info]   libavutil      58.  1.100 / 58.  1.100\n[info]   libavcodec     60.  2.100 / 60.  2.100\n[info]   libavformat    60.  2.100 / 60.  2.100\n[info]   libavdevice    60.  0.100 / 60.  0.100\n[info]   libavfilter     9.  2.100 /  9.  2.100\n[info]   libswscale      7.  0.100 /  7.  0.100\n[info]   libswresample   4.  9.100 /  4.  9.100\n[info]   libpostproc    57.  0.100 / 57.  0.100\n[info] Input #0, lavfi, from 'testsrc=duration=10':\n[info]   Duration: N/A, start: 0.000000, bitrate: N/A\n[info]   Stream #0:0: Video: wrapped_avframe, rgb24, 320x240 [SAR 1:1 DAR 4:3], 25 fps, 25 tbr, 25 tbn\n[info] Stream mapping:\n[info]   Stream #0:0 -> #0:0 (wrapped_avframe (native) -> rawvideo (native))\n[info] Press [q] to stop, [?] for help\n[info] Output #0, rawvideo, to 'pipe:':\n[info]   Metadata:\n[info]     encoder         : Lavf60.2.100\n[info]   Stream #0:0: Video: rawvideo (RGB[24] / 0x18424752), rgb24(progressive), 320x240 [SAR 1:1 DAR 4:3], q=2-31, 46080 kb/s, 25 fps, 25 tbn\n[info]     Metadata:\n[info]       encoder         : Lavc60.2.100 rawvideo\n[info] frame=    0 fps=0.0 q=0.0 size=       0kB time=-577014:32:22.77 bitrate=  -0.0kbits/s speed=N/A";

    // Emulate a stderr channel
    let mut cursor = Cursor::new(Vec::new());
    cursor.write_all(stdout_str.as_bytes()).unwrap();
    cursor.seek(SeekFrom::Start(0)).unwrap();

    let reader = BufReader::new(cursor);
    let mut parser = FfmpegLogParser::new(reader);
    let mut num_events = 0;
    while let Ok(event) = parser.parse_next_event() {
      match event {
        FfmpegEvent::LogEOF => break,
        _ => num_events += 1,
      }
    }
    assert!(num_events > 1);
  }

  /// Cover art is logged with a rate of `90k`, and with no `fps` at all when it is an input stream
  /// or a stream copy.
  #[test]
  fn test_parse_cover_art_stream() {
    for line in [
      "[info]   Stream #0:1: Video: png, rgb24(pc, gbr/unknown/unknown), 100x100 [SAR 1:1 DAR 1:1], 90k tbr, 90k tbn, start 0.025056 (attached pic)\n",
      "[info]   Stream #0:1: Video: png, rgb24(pc, gbr/unknown/unknown, progressive), 100x100 [SAR 1:1 DAR 1:1], q=2-31, 200 kb/s, 90k fps, 90k tbn (attached pic)\n",
    ] {
      let stream = try_parse_stream(line).unwrap();
      assert_eq!(stream.format, "png");
      let video_data = stream.video_data().unwrap();
      assert_eq!(video_data.width, 100);
      assert_eq!(video_data.height, 100);
      assert_eq!(video_data.fps, 90_000.0);
    }
  }

  #[test]
  fn test_parse_video_stream_without_rate() {
    let line = "[info]   Stream #0:0: Video: png, rgb24, 100x100, q=2-31, 90k tbn (attached pic)\n";
    let stream = try_parse_stream(line).unwrap();
    assert_eq!(stream.video_data().unwrap().fps, 0.0);
  }

  /// Test case for https://github.com/nathanbabcock/ffmpeg-sidecar/issues/31
  /// Covers regression in progress parsing introduced in FFmpeg 7.0
  /// The string format for `Lsize` units went from `kB` to `KiB`
  #[test]
  fn test_parse_progress_v7() {
    let line = "[info] frame=    5 fps=0.0 q=-1.0 Lsize=      10KiB time=00:00:03.00 bitrate=  27.2kbits/s speed= 283x\n";
    let progress = try_parse_progress(line).unwrap();
    assert_eq!(progress.frame, 5);
    assert_eq!(progress.fps, 0.0);
    assert_eq!(progress.q, -1.0);
    assert_eq!(progress.size_kb, 10);
    assert_eq!(progress.time, "00:00:03.00");
    assert_eq!(progress.bitrate_kbps, 27.2);
    assert_eq!(progress.speed, 283.0);
  }

  /// Check for handling first progress message w/ bitrate=N/A and speed=N/A
  /// These never appeared on Windows but showed up on Ubuntu and MacOS
  #[test]
  fn test_parse_progress_empty() {
    let line =
      "[info] frame=    0 fps=0.0 q=-0.0 size=       0kB time=00:00:00.00 bitrate=N/A speed=N/A\n";
    let progress = try_parse_progress(line).unwrap();
    assert_eq!(progress.frame, 0);
    assert_eq!(progress.fps, 0.0);
    assert_eq!(progress.q, -0.0);
    assert_eq!(progress.size_kb, 0);
    assert_eq!(progress.time, "00:00:00.00");
    assert_eq!(progress.bitrate_kbps, 0.0);
    assert_eq!(progress.speed, 0.0);
  }

  /// Check for handling progress message with no size.
  /// These can occur when exporting frames to image files (i.e. jpeg).
  #[test]
  fn test_parse_progress_no_size() {
    let line = "[info] frame=  163 fps= 13 q=4.4 size=N/A time=00:13:35.00 bitrate=N/A speed=64.7x";
    let progress = try_parse_progress(line).unwrap();
    assert_eq!(progress.frame, 163);
    assert_eq!(progress.fps, 13.0);
    assert_eq!(progress.q, 4.4);
    assert_eq!(progress.size_kb, 0);
    assert_eq!(progress.time, "00:13:35.00");
    assert_eq!(progress.bitrate_kbps, 0.0);
    assert_eq!(progress.speed, 64.7);
  }

  /// Coverage for non-utf-8 bytes: https://github.com/nathanbabcock/ffmpeg-sidecar/issues/67
  #[test]
  fn test_non_utf8() -> anyhow::Result<()> {
    // Create a dummy stderr stream with non-utf8 bytes
    let mut cursor = Cursor::new(Vec::new());
    cursor
      .write_all(b"[info] \x80\x81\x82\x83\x84\x85\x86\x87\x88\x89\n")
      .unwrap();
    cursor.seek(SeekFrom::Start(0)).unwrap();

    let event = FfmpegLogParser::new(cursor).parse_next_event()?;

    assert!(matches!(event, FfmpegEvent::Log(LogLevel::Info, _)));

    Ok(())
  }

  #[test]
  fn test_audio_progress() {
    let line = "[info] size=      66kB time=00:00:02.21 bitrate= 245.0kbits/s speed=1.07x\n";
    let progress = try_parse_progress(line).unwrap();
    assert!(progress.frame == 0);
    assert!(progress.fps == 0.0);
    assert!(progress.q == 0.0);
    assert!(progress.size_kb == 66);
    assert!(progress.time == "00:00:02.21");
    assert!(progress.bitrate_kbps == 245.0);
    assert!(progress.speed == 1.07);
  }
}
