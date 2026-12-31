//! Information about an FFmpeg process and its streams.

use std::collections::HashMap;

use crate::event::{FfmpegEvent, FfmpegInput, FfmpegOutput, LogLevel, Stream};

#[derive(Debug, Clone, Copy, PartialEq)]
enum InputTagState {
  Header,
  Tags,
  Title,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FfmpegMetadata {
  expected_output_streams: usize,
  pub outputs: Vec<FfmpegOutput>,
  pub output_streams: Vec<Stream>,
  pub inputs: Vec<FfmpegInput>,
  pub input_streams: Vec<Stream>,
  input_stream_titles: HashMap<(u32, u32), String>,
  input_tag_state: Option<InputTagState>,

  /// Whether all metadata from the parent process has been gathered into this struct
  completed: bool,
}

impl Default for FfmpegMetadata {
  fn default() -> Self {
    Self::new()
  }
}

impl FfmpegMetadata {
  pub fn new() -> Self {
    Self {
      expected_output_streams: 0,
      outputs: Vec::new(),
      output_streams: Vec::new(),
      inputs: Vec::new(),
      input_streams: Vec::new(),
      input_stream_titles: HashMap::new(),
      input_tag_state: None,
      completed: false,
    }
  }

  pub fn is_completed(&self) -> bool {
    self.completed
  }

  /// A shortcut to obtain the expected duration (in seconds).
  ///
  /// Usually this is the duration of the first input stream. Theoretically
  /// different streams could have different (or conflicting) durations, but
  /// this handles the common case.
  pub fn duration(&self) -> Option<f64> {
    self.inputs.first().and_then(|input| input.duration)
  }

  /// The title FFmpeg logged for an input stream, if present.
  ///
  /// Use the stream's `parent_index` and `stream_index` (e.g. 0 and 2 for `#0:2`).
  /// File and chapter titles are not stream titles.
  ///
  /// ```no_run
  /// # use ffmpeg_sidecar::iter::FfmpegIterator;
  /// # fn titles(mut events: FfmpegIterator) -> ffmpeg_sidecar::Result<()> {
  /// let metadata = events.collect_metadata()?;
  /// for stream in &metadata.input_streams {
  ///   if let Some(title) = metadata.input_stream_title(stream.parent_index, stream.stream_index) {
  ///     println!("{title}");
  ///   }
  /// }
  /// # Ok(())
  /// # }
  /// ```
  pub fn input_stream_title(&self, input_index: u32, stream_index: u32) -> Option<&str> {
    self
      .input_stream_titles
      .get(&(input_index, stream_index))
      .map(String::as_str)
      .filter(|title| !title.trim().is_empty())
  }

  // Stream tags follow the stream event in separate log lines. Only read the
  // Metadata block immediately following a successfully parsed input stream.
  fn read_input_tag(&mut self, event: Option<&FfmpegEvent>) -> Option<InputTagState> {
    use InputTagState::*;
    let line = match event? {
      FfmpegEvent::ParsedInputStream(_) => return Some(Header),
      FfmpegEvent::Log(LogLevel::Info | LogLevel::Unknown, line) => line,
      _ => return None,
    };
    let state = self.input_tag_state?;
    let line = line.strip_prefix("[info]").unwrap_or(line).trim();
    if state == Header {
      return (line == "Metadata:").then_some(Tags);
    }

    let (key, value) = line.split_once(':')?;
    let stream = self.input_streams.last()?;
    let id = (stream.parent_index, stream.stream_index);
    match state {
      Tags if key.trim().eq_ignore_ascii_case("title") => {
        self.input_stream_titles.insert(id, value.trim().to_owned());
        Some(Title)
      }
      // Empty values and blank continuation lines are valid metadata.
      Tags => match line {
        "Side data:" | "Metadata:" | "Chapters:" | "Stream mapping:" => None,
        _ => Some(Tags),
      },
      // FFmpeg repeats the separator with a blank key for multiline values.
      Title if key.is_empty() => {
        let title = self.input_stream_titles.get_mut(&id)?;
        title.push('\n');
        title.push_str(value.trim());
        Some(Title)
      }
      _ => None,
    }
  }

  pub fn handle_event(&mut self, item: &Option<FfmpegEvent>) -> anyhow::Result<()> {
    if self.is_completed() {
      anyhow::bail!("Metadata is already completed")
    }

    self.input_tag_state = self.read_input_tag(item.as_ref());
    match item {
      // Every stream mapping corresponds to one output stream
      // We count these to know when we've received all the output streams
      Some(FfmpegEvent::ParsedStreamMapping(_)) => self.expected_output_streams += 1,
      Some(FfmpegEvent::ParsedInput(input)) => self.inputs.push(input.clone()),
      Some(FfmpegEvent::ParsedOutput(output)) => self.outputs.push(output.clone()),
      Some(FfmpegEvent::ParsedDuration(duration)) => {
        if let Some(input) = self.inputs.get_mut(duration.input_index as usize) {
          input.duration = Some(duration.duration);
        }
      }
      Some(FfmpegEvent::ParsedOutputStream(stream)) => self.output_streams.push(stream.clone()),
      Some(FfmpegEvent::ParsedInputStream(stream)) => self.input_streams.push(stream.clone()),
      _ => (),
    }

    if self.expected_output_streams > 0 && self.output_streams.len() == self.expected_output_streams
    {
      self.completed = true;
    }

    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::log_parser::FfmpegLogParser;

  fn metadata(log: &str) -> FfmpegMetadata {
    let mut parser = FfmpegLogParser::new(log.as_bytes());
    let mut metadata = FfmpegMetadata::new();
    while !metadata.is_completed() {
      let event = parser.parse_next_event().unwrap();
      if event == FfmpegEvent::LogEOF {
        break;
      }
      metadata.handle_event(&Some(event)).unwrap();
    }
    metadata
  }

  #[test]
  fn input_titles_after_empty_metadata_values() {
    let info = metadata(
      "Input #0, nut, from 'input.nut':
         Stream #0:0: Video: rawvideo, rgb24, 16x16, 1 fps
           Metadata:
             handler_name    :
             title           : After empty
         Stream #0:1: Subtitle: subrip
           Metadata:
             artist          : Top
                             :
                             : Bottom
             title           : After blank line
         Stream #0:2: Subtitle: subrip
           Metadata:
             title           :
                             : Second line",
    );
    assert_eq!(info.input_stream_title(0, 0), Some("After empty"));
    assert_eq!(info.input_stream_title(0, 1), Some("After blank line"));
    assert_eq!(info.input_stream_title(0, 2), Some("\nSecond line"));
  }

  #[test]
  fn input_titles_are_scoped_to_the_stream_metadata_block() {
    let info = metadata(
      "Input #0, matroska, from 'first.mkv':
         Metadata:
           title           : Container
         Stream #0:0(eng): Audio: pcm_s16le, 8000 Hz, mono, s16
           Metadata:
             encoder         : Lavc
             TITLE           : Commentary: part 1
                             : continued
         Stream #0:1: Subtitle: subrip
           Metadata:
             handler_name    : No title
           Side data:
             title           : Unrelated
       Input #1, matroska, from 'second.mkv':
         Stream #1:0(zho): Subtitle: subrip
           Metadata:
             title           : 字幕
         Stream #1:1: Subtitle: subrip
           Metadata:
             title           :
       Output #0, null, to 'pipe:':
         Stream #0:0: Audio: pcm_s16le, 8000 Hz, mono, s16
           Metadata:
             title           : Output",
    );
    assert_eq!(
      info.input_stream_title(0, 0),
      Some("Commentary: part 1\ncontinued")
    );
    assert_eq!(info.input_stream_title(0, 1), None);
    assert_eq!(info.input_stream_title(1, 0), Some("字幕"));
    assert_eq!(info.input_stream_title(1, 1), None);
    assert_eq!(info.input_stream_title(9, 0), None);
  }

  #[test]
  fn a_title_containing_stream_mapping_does_not_change_sections() {
    let info = metadata(
      "[info] Input #0, matroska, from 'input.mkv':
       [info]   Stream #0:0: Audio: pcm_s16le, 8000 Hz, mono, s16
       [info]     Metadata:
       [info]       title           : Stream mapping: commentary
       [info]   Stream #0:1: Subtitle: subrip
       [info]     Metadata:
       [info]       title           : Captions
       [info] Stream mapping:
       [info]   Stream #0:0 -> #0:0 (copy)
       [info] Output #0, null, to 'pipe:':
       [info]   Stream #0:0: Audio: pcm_s16le, 8000 Hz, mono, s16",
    );
    assert!(info.is_completed());
    assert_eq!(
      info.input_stream_title(0, 0),
      Some("Stream mapping: commentary")
    );
    assert_eq!(info.input_stream_title(0, 1), Some("Captions"));
  }
}
