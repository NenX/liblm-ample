use std::iter::Peekable;
use std::str::Chars;

const TERMINAL_BACKGROUND: (u8, u8, u8) = (0x0b, 0x0f, 0x14);

/// ANSI 16 色在深色终端下的常用配色，保证与常见控制台观感一致。
const ANSI_PALETTE: [(u8, u8, u8); 16] = [
  (0x00, 0x00, 0x00),
  (0xcd, 0x31, 0x31),
  (0x0d, 0xbc, 0x79),
  (0xe5, 0xe5, 0x10),
  (0x24, 0x72, 0xc8),
  (0xbc, 0x3f, 0xbc),
  (0x11, 0xa8, 0xcd),
  (0xe5, 0xe5, 0xe5),
  (0x66, 0x66, 0x66),
  (0xf1, 0x4c, 0x4c),
  (0x23, 0xd1, 0x8b),
  (0xf5, 0xf5, 0x43),
  (0x3b, 0x8e, 0xea),
  (0xd6, 0x70, 0xd6),
  (0x29, 0xb8, 0xdb),
  (0xff, 0xff, 0xff),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnsiColor {
  Indexed(u8),
  Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct AnsiStyle {
  fg: Option<AnsiColor>,
  bg: Option<AnsiColor>,
  bold: bool,
  dim: bool,
  italic: bool,
  underline: bool,
  strikethrough: bool,
  reverse: bool,
  hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StyledRun {
  style: AnsiStyle,
  text: String,
}

/// 将带 ANSI 控制序列的日志转换为 Slint `StyledText` 可解析的 Markdown。
///
/// 只保留文本样式相关的 SGR 序列，其余终端控制序列会被忽略；
/// 行内的 `\r` 和清行序列按控制台覆盖当前行的效果处理。
pub fn ansi_to_markdown(input: &str) -> String {
  let lines = parse_styled_lines(input);
  let mut markdown = String::with_capacity(input.len());
  for (line_index, line) in lines.iter().enumerate() {
    if line_index > 0 {
      markdown.push('\n');
    }
    let mut line_markdown = String::new();
    for run in line {
      let text = linkify_output(&run.text);
      line_markdown.push_str(&apply_markdown_style(&run.style, &text));
    }
    markdown.push_str(&protect_leading_whitespace(&line_markdown));
  }
  markdown
}

/// 去除 ANSI 控制序列后的纯文本，用于样式解析失败时的兜底显示。
pub fn ansi_to_plain_text(input: &str) -> String {
  parse_styled_lines(input)
    .iter()
    .map(|line| line.iter().map(|run| run.text.as_str()).collect::<String>())
    .collect::<Vec<_>>()
    .join("\n")
}

#[derive(Default)]
struct StyledLinesBuilder {
  lines: Vec<Vec<StyledRun>>,
  current: Vec<StyledRun>,
  pending_carriage_return: bool,
}

impl StyledLinesBuilder {
  fn push_char(&mut self, character: char, style: AnsiStyle) {
    if self.pending_carriage_return {
      self.current.clear();
      self.pending_carriage_return = false;
    }
    if let Some(run) = self.current.last_mut()
      && run.style == style
    {
      run.text.push(character);
      return;
    }
    self.current.push(StyledRun {
      style,
      text: character.to_string(),
    });
  }

  fn backspace(&mut self) {
    if self.pending_carriage_return {
      self.current.clear();
      self.pending_carriage_return = false;
    }
    if let Some(run) = self.current.last_mut() {
      run.text.pop();
      if run.text.is_empty() {
        self.current.pop();
      }
    }
  }

  fn newline(&mut self) {
    self.pending_carriage_return = false;
    let line = std::mem::take(&mut self.current);
    self.lines.push(line);
  }

  fn carriage_return(&mut self) {
    self.pending_carriage_return = true;
  }

  fn clear_line(&mut self) {
    self.current.clear();
    self.pending_carriage_return = false;
  }

  fn clear(&mut self) {
    self.lines.clear();
    self.current.clear();
    self.pending_carriage_return = false;
  }

  fn finish(mut self) -> Vec<Vec<StyledRun>> {
    if !self.current.is_empty() || self.lines.is_empty() {
      self.lines.push(self.current);
    }
    self.lines
  }
}

/// 返回最后一个完整清屏控制序列之后的内容。
///
/// 支持常见的跨平台清屏序列：`ESC c`（RIS）、`CSI 2 J`（清屏）、
/// `CSI 3 J`（清滚动缓冲）以及换页符 `\f`。
/// 若输入尾部只有不完整的转义序列，则保持不变，等待后续分块补齐。
pub fn strip_before_last_clear(input: &str) -> &str {
  let bytes = input.as_bytes();
  let mut index = 0usize;
  let mut last_clear_end = 0usize;
  while index < bytes.len() {
    match bytes[index] {
      0x0c => {
        index += 1;
        last_clear_end = index;
      }
      0x1b => {
        index += 1;
        if index >= bytes.len() {
          break;
        }
        match bytes[index] {
          b'c' => {
            index += 1;
            last_clear_end = index;
          }
          b'[' => {
            index += 1;
            let parameters_start = index;
            while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
              index += 1;
            }
            if index < bytes.len() {
              let final_byte = bytes[index];
              if final_byte == b'J'
                && matches!(&input[parameters_start..index], "2" | "3" | "?2" | "?3")
              {
                last_clear_end = index + 1;
              }
              index += 1;
            }
          }
          b']' => index = skip_osc_bytes(bytes, index + 1),
          b'P' | b'_' | b'^' | b'X' => {
            index = skip_string_terminated_bytes(bytes, index + 1);
          }
          b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' => {
            index = (index + 1).min(bytes.len());
          }
          _ => index += 1,
        }
      }
      _ => index += 1,
    }
  }
  &input[last_clear_end..]
}

fn skip_osc_bytes(bytes: &[u8], mut index: usize) -> usize {
  while index < bytes.len() {
    if bytes[index] == 0x07 {
      return index + 1;
    }
    if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'\\') {
      return index + 2;
    }
    index += 1;
  }
  bytes.len()
}

fn skip_string_terminated_bytes(bytes: &[u8], mut index: usize) -> usize {
  while index < bytes.len() {
    if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'\\') {
      return index + 2;
    }
    index += 1;
  }
  bytes.len()
}

/// 避免 Markdown 把行首缩进解析成缩进代码块，同时保留控制台中的对齐空格。
fn protect_leading_whitespace(line: &str) -> String {
  let mut protected = String::with_capacity(line.len());
  let mut started = false;
  for character in line.chars() {
    if !started && character == ' ' {
      protected.push_str("&#32;");
    } else if !started && character == '\t' {
      protected.push_str("&#9;");
    } else {
      started = true;
      protected.push(character);
    }
  }
  protected
}

fn parse_styled_lines(input: &str) -> Vec<Vec<StyledRun>> {
  let mut builder = StyledLinesBuilder::default();
  let mut style = AnsiStyle::default();
  let mut characters = input.chars().peekable();

  while let Some(character) = characters.next() {
    match character {
      '\x1b' => handle_escape_sequence(&mut characters, &mut style, &mut builder),
      '\r' => {
        if characters.peek() != Some(&'\n') {
          builder.carriage_return();
        }
      }
      '\n' => builder.newline(),
      '\t' => builder.push_char('\t', style),
      '\x08' => builder.backspace(),
      '\x0c' => builder.clear(),
      character if character.is_control() => {}
      character => builder.push_char(character, style),
    }
  }

  builder.finish()
}

fn handle_escape_sequence(
  characters: &mut Peekable<Chars<'_>>,
  style: &mut AnsiStyle,
  builder: &mut StyledLinesBuilder,
) {
  match characters.next() {
    Some('[') => {
      let mut parameters = String::new();
      for character in characters.by_ref() {
        if ('@'..='~').contains(&character) {
          if character == 'm' && !parameters.starts_with(['?', '>', '<', '=']) {
            apply_sgr(&parameters, style);
          } else if character == 'K' {
            let parameter = parameters.trim_start_matches('?');
            if parameter == "2" {
              builder.clear_line();
            }
          } else if character == 'J' && matches!(parameters.trim_start_matches('?'), "2" | "3") {
            builder.clear();
          }
          break;
        }
        parameters.push(character);
      }
    }
    Some('c') => {
      builder.clear();
      *style = AnsiStyle::default();
    }
    Some(']') => skip_osc_sequence(characters),
    Some('P' | '_' | '^' | 'X') => skip_string_terminated_sequence(characters),
    Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
      characters.next();
    }
    Some(_) | None => {}
  }
}

fn skip_osc_sequence(characters: &mut Peekable<Chars<'_>>) {
  while let Some(character) = characters.next() {
    if character == '\x07' {
      break;
    }
    if character == '\x1b' && characters.peek() == Some(&'\\') {
      characters.next();
      break;
    }
  }
}

fn skip_string_terminated_sequence(characters: &mut Peekable<Chars<'_>>) {
  while let Some(character) = characters.next() {
    if character == '\x1b' && characters.peek() == Some(&'\\') {
      characters.next();
      break;
    }
  }
}

fn apply_sgr(parameters: &str, style: &mut AnsiStyle) {
  if parameters.is_empty() {
    *style = AnsiStyle::default();
    return;
  }

  let parts = parameters.split(';').collect::<Vec<_>>();
  let mut index = 0;
  while index < parts.len() {
    let part = parts[index];
    if part.contains(':') {
      apply_colon_sgr(part, style);
      index += 1;
      continue;
    }

    let code = parse_sgr_number(part).unwrap_or(0);
    match code {
      0 => *style = AnsiStyle::default(),
      1 => style.bold = true,
      2 => style.dim = true,
      3 => style.italic = true,
      4 => style.underline = true,
      7 => style.reverse = true,
      8 => style.hidden = true,
      9 => style.strikethrough = true,
      21 | 22 => {
        style.bold = false;
        style.dim = false;
      }
      23 => style.italic = false,
      24 => style.underline = false,
      27 => style.reverse = false,
      28 => style.hidden = false,
      29 => style.strikethrough = false,
      30..=37 => style.fg = Some(AnsiColor::Indexed((code - 30) as u8)),
      38 => {
        if let Some((color, consumed)) = parse_extended_color(&parts[index + 1..]) {
          style.fg = Some(color);
          index += consumed;
        }
      }
      39 => style.fg = None,
      40..=47 => style.bg = Some(AnsiColor::Indexed((code - 40) as u8)),
      48 => {
        if let Some((color, consumed)) = parse_extended_color(&parts[index + 1..]) {
          style.bg = Some(color);
          index += consumed;
        }
      }
      49 => style.bg = None,
      90..=97 => style.fg = Some(AnsiColor::Indexed((code - 90 + 8) as u8)),
      100..=107 => style.bg = Some(AnsiColor::Indexed((code - 100 + 8) as u8)),
      _ => {}
    }
    index += 1;
  }
}

fn apply_colon_sgr(part: &str, style: &mut AnsiStyle) {
  let parts = part.split(':').collect::<Vec<_>>();
  let Some(code) = parts.first().and_then(|part| parse_sgr_number(part)) else {
    return;
  };
  match code {
    4 => style.underline = true,
    38 => {
      if let Some(color) = parse_colon_color(&parts[1..]) {
        style.fg = Some(color);
      }
    }
    48 => {
      if let Some(color) = parse_colon_color(&parts[1..]) {
        style.bg = Some(color);
      }
    }
    _ => {}
  }
}

fn parse_colon_color(parts: &[&str]) -> Option<AnsiColor> {
  let mode = parse_sgr_number(parts.first()?)?;
  match mode {
    5 => {
      let index = parse_sgr_number(parts.get(1)?)?;
      Some(AnsiColor::Indexed(index.min(255) as u8))
    }
    2 => {
      let mut channels = Vec::new();
      for part in &parts[1..] {
        if part.is_empty() {
          continue;
        }
        if let Some(value) = parse_sgr_number(part) {
          channels.push(value.min(255) as u8);
        }
      }
      if channels.len() < 3 {
        return None;
      }
      let start = channels.len() - 3;
      Some(AnsiColor::Rgb(
        channels[start],
        channels[start + 1],
        channels[start + 2],
      ))
    }
    _ => None,
  }
}

fn parse_extended_color(parts: &[&str]) -> Option<(AnsiColor, usize)> {
  let mode = parse_sgr_number(parts.first()?)?;
  match mode {
    5 => {
      let index = parse_sgr_number(parts.get(1)?)?;
      Some((AnsiColor::Indexed(index.min(255) as u8), 2))
    }
    2 => {
      let red = parse_sgr_number(parts.get(1)?)?;
      let green = parse_sgr_number(parts.get(2)?)?;
      let blue = parse_sgr_number(parts.get(3)?)?;
      Some((
        AnsiColor::Rgb(
          red.min(255) as u8,
          green.min(255) as u8,
          blue.min(255) as u8,
        ),
        4,
      ))
    }
    _ => None,
  }
}

fn parse_sgr_number(value: &str) -> Option<u16> {
  if value.is_empty() {
    return Some(0);
  }
  value.parse::<u16>().ok()
}

fn apply_markdown_style(style: &AnsiStyle, text: &str) -> String {
  if text.is_empty() {
    return String::new();
  }

  let mut rendered = text.to_string();
  if style.underline {
    rendered = format!("<u>{rendered}</u>");
  }
  if style.strikethrough {
    rendered = format!("~~{rendered}~~");
  }
  if style.italic {
    rendered = format!("*{rendered}*");
  }
  if style.bold {
    rendered = format!("**{rendered}**");
  }

  let foreground = if style.hidden {
    Some(AnsiColor::Rgb(
      TERMINAL_BACKGROUND.0,
      TERMINAL_BACKGROUND.1,
      TERMINAL_BACKGROUND.2,
    ))
  } else if style.reverse {
    style.bg.or(style.fg)
  } else {
    style.fg
  };

  if let Some(color) = foreground {
    let (red, green, blue) = resolve_color(color, style.bold, style.dim);
    rendered = format!("<font color=\"#{red:02x}{green:02x}{blue:02x}\">{rendered}</font>");
  }

  rendered
}

fn resolve_color(color: AnsiColor, bold: bool, dim: bool) -> (u8, u8, u8) {
  let color = match color {
    AnsiColor::Indexed(index) => resolve_indexed_color(index, bold),
    AnsiColor::Rgb(red, green, blue) => (red, green, blue),
  };
  if dim { dim_color(color) } else { color }
}

fn resolve_indexed_color(index: u8, bold: bool) -> (u8, u8, u8) {
  match index {
    0..=15 => {
      let mut palette_index = index as usize;
      if bold && palette_index < 8 {
        palette_index += 8;
      }
      ANSI_PALETTE[palette_index]
    }
    16..=231 => {
      let index = index - 16;
      let levels = [0u8, 95, 135, 175, 215, 255];
      (
        levels[(index / 36) as usize],
        levels[((index / 6) % 6) as usize],
        levels[(index % 6) as usize],
      )
    }
    232..=255 => {
      let gray = 8 + (index - 232) * 10;
      (gray, gray, gray)
    }
  }
}

fn dim_color((red, green, blue): (u8, u8, u8)) -> (u8, u8, u8) {
  let (background_red, background_green, background_blue) = TERMINAL_BACKGROUND;
  let blend = |channel: u8, background: u8| -> u8 {
    ((channel as u16 * 60 + background as u16 * 40) / 100) as u8
  };
  (
    blend(red, background_red),
    blend(green, background_green),
    blend(blue, background_blue),
  )
}

fn linkify_output(output: &str) -> String {
  let mut result = String::with_capacity(output.len());
  let mut remaining = output;

  while let Some((start, prefix)) = ["https://", "http://"]
    .into_iter()
    .filter_map(|prefix| remaining.find(prefix).map(|start| (start, prefix)))
    .min_by_key(|(start, _)| *start)
  {
    result.push_str(&escape_markdown(&remaining[..start]));
    let after_prefix = &remaining[start..];
    let end = after_prefix
      .find(|character: char| {
        character.is_whitespace() || matches!(character, '<' | '>' | '"' | '\'' | '`')
      })
      .unwrap_or(after_prefix.len());
    let mut url_end = end;
    while url_end > prefix.len()
      && matches!(
        after_prefix.as_bytes()[url_end - 1],
        b'.' | b',' | b';' | b'!'
      )
    {
      url_end -= 1;
    }

    if url_end == prefix.len() {
      result.push_str(&escape_markdown(prefix));
      remaining = &after_prefix[prefix.len()..];
      continue;
    }

    result.push('<');
    result.push_str(&after_prefix[..url_end]);
    result.push('>');
    remaining = &after_prefix[url_end..];
  }

  result.push_str(&escape_markdown(remaining));
  result
}

fn escape_markdown(text: &str) -> String {
  let mut escaped = String::with_capacity(text.len());
  for character in text.chars() {
    match character {
      '&' => escaped.push_str("&amp;"),
      '<' => escaped.push_str("&lt;"),
      '>' => escaped.push_str("&gt;"),
      '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.' | '!'
      | '|' | '~' => {
        escaped.push('\\');
        escaped.push(character);
      }
      _ => escaped.push(character),
    }
  }
  escaped
}

#[cfg(test)]
mod tests {
  use super::{ansi_to_markdown, linkify_output, strip_before_last_clear};

  fn assert_markdown_parses(markdown: &str) {
    assert!(
      slint::StyledText::from_markdown(markdown).is_ok(),
      "generated markdown should parse: {markdown}"
    );
  }

  #[test]
  fn plain_output_keeps_links_and_escapes_markup() {
    assert_eq!(
      linkify_output("Visit https://example.com/page. <script>alert(1)</script>"),
      "Visit <https://example.com/page>\\. &lt;script&gt;alert\\(1\\)&lt;/script&gt;"
    );
    assert_eq!(ansi_to_markdown("plain message"), "plain message");
  }

  #[test]
  fn basic_colors_and_reset_are_rendered() {
    let markdown = ansi_to_markdown("normal \x1b[31merror\x1b[0m ok");
    assert_eq!(markdown, "normal <font color=\"#cd3131\">error</font> ok");
    assert_markdown_parses(&markdown);
  }

  #[test]
  fn bright_and_extended_colors_are_rendered() {
    let markdown = ansi_to_markdown(
      "\x1b[92mbright\x1b[39m \x1b[38;5;208morange\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[0m",
    );
    assert_eq!(
      markdown,
      "<font color=\"#23d18b\">bright</font> <font color=\"#ff8700\">orange</font> <font color=\"#010203\">rgb</font>"
    );
    assert_markdown_parses(&markdown);

    let colon = ansi_to_markdown("\x1b[38:2::10:20:30mcolon\x1b[0m");
    assert_eq!(colon, "<font color=\"#0a141e\">colon</font>");
    assert_markdown_parses(&colon);
  }

  #[test]
  fn text_attributes_are_rendered() {
    let markdown = ansi_to_markdown(
      "\x1b[1mbold\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munderline\x1b[0m \x1b[9mstrike\x1b[0m",
    );
    assert_eq!(markdown, "**bold** *italic* <u>underline</u> ~~strike~~");
    assert_markdown_parses(&markdown);

    let combined = ansi_to_markdown("\x1b[1;31mred bold\x1b[0m");
    assert_eq!(combined, "<font color=\"#f14c4c\">**red bold**</font>");
    assert_markdown_parses(&combined);
  }

  #[test]
  fn colored_links_stay_clickable() {
    let markdown = ansi_to_markdown("\x1b[36mhttps://example.com/path\x1b[0m");
    assert!(
      markdown.contains("<font color=\"#11a8cd\"><https://example.com/path></font>"),
      "unexpected markdown: {markdown}"
    );
    assert_markdown_parses(&markdown);
    let styled_debug = format!("{:?}", slint::StyledText::from_markdown(&markdown).unwrap());
    assert!(styled_debug.contains("https://example.com/path"));
  }

  #[test]
  fn carriage_returns_overwrite_the_current_line() {
    assert_eq!(ansi_to_markdown("10%\r50%\rdone"), "done");
    assert_eq!(ansi_to_markdown("line1\r\nline2"), "line1\nline2");
    assert_eq!(ansi_to_markdown("old\r\x1b[2Knew"), "new");
  }

  #[test]
  fn colored_line_start_and_indentation_stay_parseable() {
    let colored_line = ansi_to_markdown("\x1b[32msuccess\x1b[0m");
    assert_eq!(colored_line, "<font color=\"#0dbc79\">success</font>");
    assert_markdown_parses(&colored_line);

    let indented = ansi_to_markdown("    indented line");
    assert_eq!(indented, "&#32;&#32;&#32;&#32;indented line");
    assert_markdown_parses(&indented);
    let styled_debug = format!("{:?}", slint::StyledText::from_markdown(&indented).unwrap());
    assert!(
      styled_debug.contains("    indented line"),
      "leading spaces should be preserved: {styled_debug}"
    );
  }

  #[test]
  fn adjacent_style_runs_are_parseable() {
    let markdown =
      ansi_to_markdown("\x1b[31mred\x1b[32mgreen\x1b[0m \x1b[1mbold\x1b[22m\x1b[3mitalic\x1b[23m");
    assert_markdown_parses(&markdown);
  }
  #[test]
  fn non_sgr_control_sequences_are_removed() {
    assert_eq!(
      ansi_to_markdown("\x1b[2K\x1b[?25lvisible\x1b]0;title\x07\x1b[?25h"),
      "visible"
    );
  }

  #[test]
  fn clear_sequences_discard_previous_output() {
    assert_eq!(ansi_to_markdown("old\x1bcnew"), "new");
    assert_eq!(ansi_to_markdown("old\x1b[2Jnew"), "new");
    assert_eq!(ansi_to_markdown("old\x1b[2J\x1b[Hnew"), "new");
    assert_eq!(ansi_to_markdown("old\x1b[3Jnew"), "new");
    assert_eq!(ansi_to_markdown("old\x0cnew"), "new");
    assert_eq!(ansi_to_markdown("\x1b[31mold\x1bcplain"), "plain");
    assert_eq!(ansi_to_markdown("old\x1b[2J"), "");
  }

  #[test]
  fn clear_sequence_scanner_handles_chunks_and_osc() {
    assert_eq!(strip_before_last_clear("old\x1b[2Jmid\x1b[3Jnew"), "new");
    assert_eq!(strip_before_last_clear("old\x1bc"), "");
    assert_eq!(strip_before_last_clear("old\x1b[2"), "old\x1b[2");
    assert_eq!(
      strip_before_last_clear("\x1b]0;old\x1b[2Jtitle\x07keep"),
      "\x1b]0;old\x1b[2Jtitle\x07keep"
    );
    assert_eq!(
      strip_before_last_clear("\x1b]0;title\x07old\x1bcnew"),
      "new"
    );
  }
}
