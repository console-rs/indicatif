use std::collections::HashMap;
use std::fmt::{self, Formatter, Write};
use std::mem;
use std::str::FromStr;
#[cfg(feature = "unicode-width")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(feature = "unicode-width")]
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[cfg(not(feature = "unicode-width"))]
use console::measure_text_width;
use console::{AnsiCodeIterator, Style};
#[cfg(feature = "unicode-segmentation")]
use unicode_segmentation::UnicodeSegmentation;
#[cfg(all(target_arch = "wasm32", feature = "wasmbind"))]
use web_time::Instant;

use crate::draw_target::LineType;
use crate::format::{
    BinaryBytes, DecimalBytes, FormattedDuration, HumanBytes, HumanCount, HumanDuration,
    HumanFloatCount,
};
use crate::state::{ProgressState, TabExpandedString, DEFAULT_TAB_WIDTH};

#[derive(Clone)]
pub struct ProgressStyle {
    tick_strings: Vec<Box<str>>,
    progress_chars: Vec<Box<str>>,
    template: Template,
    // how unicode-big each char in progress_chars is
    char_width: usize,
    tab_width: usize,
    pub(crate) format_map: HashMap<&'static str, CustomFormatKey>,
}

impl ProgressStyle {
    /// Returns the default progress bar style for bars
    pub fn default_bar() -> Self {
        Self::new(Template::from_str("{wide_bar} {pos}/{len}").unwrap())
    }

    /// Returns the default progress bar style for spinners
    pub fn default_spinner() -> Self {
        Self::new(Template::from_str("{spinner} {msg}").unwrap())
    }

    /// Sets the template string for the progress bar
    ///
    /// Review the [list of template keys](../index.html#templates) for more information.
    pub fn with_template(template: &str) -> Result<Self, TemplateError> {
        Ok(Self::new(Template::from_str(template)?))
    }

    pub(crate) fn set_tab_width(&mut self, new_tab_width: usize) {
        self.tab_width = new_tab_width;
        self.template.set_tab_width(new_tab_width);
    }

    /// Specifies that the progress bar is intended to be printed to stderr
    ///
    /// The progress bar will determine whether to enable/disable colors based on stderr
    /// instead of stdout. Under the hood, this uses [`console::colors_enabled_stderr`].
    pub(crate) fn set_for_stderr(&mut self) {
        for part in &mut self.template.parts {
            let (style, alt_style) = match part {
                TemplatePart::Placeholder {
                    style, alt_style, ..
                } => (style, alt_style),
                _ => continue,
            };
            if let Some(s) = style.take() {
                *style = Some(s.for_stderr())
            }
            if let Some(s) = alt_style.take() {
                *alt_style = Some(s.for_stderr())
            }
        }
    }

    pub fn new(template: Template) -> Self {
        let progress_chars = segment("█░");
        let char_width = width(&progress_chars);
        Self {
            tick_strings: "⠁⠁⠉⠙⠚⠒⠂⠂⠒⠲⠴⠤⠄⠄⠤⠠⠠⠤⠦⠖⠒⠐⠐⠒⠓⠋⠉⠈⠈ "
                .chars()
                .map(|c| c.to_string().into())
                .collect(),
            progress_chars,
            char_width,
            template,
            format_map: HashMap::default(),
            tab_width: DEFAULT_TAB_WIDTH,
        }
    }

    /// Sets the tick character sequence for spinners
    ///
    /// Note that the last character is used as the [final tick string][Self::get_final_tick_str()].
    /// At least two characters are required to provide a non-final and final state.
    pub fn tick_chars(mut self, s: &str) -> Self {
        self.tick_strings = s.chars().map(|c| c.to_string().into()).collect();
        // Format bar will panic with some potentially confusing message, better to panic here
        // with a message explicitly informing of the problem
        assert!(
            self.tick_strings.len() >= 2,
            "at least 2 tick chars required"
        );
        self
    }

    /// Sets the tick string sequence for spinners
    ///
    /// Note that the last string is used as the [final tick string][Self::get_final_tick_str()].
    /// At least two strings are required to provide a non-final and final state.
    pub fn tick_strings(mut self, s: &[&str]) -> Self {
        self.tick_strings = s.iter().map(|s| s.to_string().into()).collect();
        // Format bar will panic with some potentially confusing message, better to panic here
        // with a message explicitly informing of the problem
        assert!(
            self.tick_strings.len() >= 2,
            "at least 2 tick strings required"
        );
        self
    }

    /// Sets the progress characters `(filled, current, to do)`
    ///
    /// You can pass more than three for a more detailed display.
    /// All passed grapheme clusters need to be of equal width.
    pub fn progress_chars(mut self, s: &str) -> Self {
        self.progress_chars = segment(s);
        // Format bar will panic with some potentially confusing message, better to panic here
        // with a message explicitly informing of the problem
        assert!(
            self.progress_chars.len() >= 2,
            "at least 2 progress chars required"
        );
        self.char_width = width(&self.progress_chars);
        self
    }

    /// Adds a custom key that owns a [`ProgressTracker`] to the template
    pub fn with_key<S: ProgressTracker + 'static>(mut self, key: &'static str, f: S) -> Self {
        self.format_map
            .insert(key, CustomFormatKey::Normal(Box::new(f)));
        self
    }

    /// Adds a custom key that owns a [`WidthAwareProgressRenderer`] to the template
    ///
    /// The renderer receives the remaining width in terminal columns, capped by
    /// any explicit placeholder width. Its output is padded or truncated to that
    /// width using the placeholder's alignment.
    ///
    /// # Errors
    ///
    /// Returns an error if a template line uses a custom width-aware key alongside
    /// another width-aware placeholder, including a second use of the same key.
    /// The built-in `wide_bar` and `wide_msg` are width-aware unless overridden
    /// with [`Self::with_key`]. Register such overrides before the width-aware key.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::fmt::Write;
    /// use indicatif::{ProgressBar, ProgressState, ProgressStyle};
    ///
    /// let style = ProgressStyle::with_template("[{fill}] {percent}%")?
    ///     .with_width_aware_key("fill", |state: &ProgressState, width: usize, out: &mut dyn Write| {
    ///         let filled = (state.fraction() * width as f32) as usize;
    ///         out.write_str(&"#".repeat(filled)).unwrap();
    ///     })?;
    /// let bar = ProgressBar::new(100).with_style(style);
    /// bar.set_position(25);
    /// # Ok::<(), indicatif::style::TemplateError>(())
    /// ```
    pub fn with_width_aware_key<S: WidthAwareProgressRenderer + 'static>(
        mut self,
        key: &'static str,
        f: S,
    ) -> Result<Self, TemplateError> {
        self.format_map
            .insert(key, CustomFormatKey::WidthAware(Box::new(f)));
        self.template.validate_width_aware_keys(&self.format_map)?;
        Ok(self)
    }

    /// Sets the template string for the progress bar
    ///
    /// Review the [list of template keys](../index.html#templates) for more information.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid template syntax or conflicting placeholders
    /// as described in [`Self::with_width_aware_key`].
    pub fn template(mut self, s: &str) -> Result<Self, TemplateError> {
        let template = Template::from_str(s)?;
        template.validate_width_aware_keys(&self.format_map)?;
        self.template = template;
        Ok(self)
    }

    fn current_tick_str(&self, state: &ProgressState) -> &str {
        match state.is_finished() {
            true => self.get_final_tick_str(),
            false => self.get_tick_str(state.tick),
        }
    }

    /// Returns the tick string for a given number
    pub fn get_tick_str(&self, idx: u64) -> &str {
        &self.tick_strings[(idx as usize) % (self.tick_strings.len() - 1)]
    }

    /// Returns the tick string for the finished state
    pub fn get_final_tick_str(&self) -> &str {
        &self.tick_strings[self.tick_strings.len() - 1]
    }

    fn format_bar(
        &self,
        fract: f32,
        width: usize,
        style: Option<&Style>,
        alt_style: Option<&Style>,
    ) -> BarDisplay<'_> {
        // The number of clusters from progress_chars to write (rounding down).
        let width = width / self.char_width;
        // The number of full clusters (including a fractional component for a partially-full one).
        let fill = fract * width as f32;
        // The number of entirely full clusters (by truncating `fill`).
        let entirely_filled = fill as usize;

        // if the bar is not entirely empty or full (meaning we need to draw the "current"
        // character between the filled and "to do" segment)
        let cur = if fill > 0.0 && entirely_filled < width {
            // Number of fine-grained progress entries in progress_chars.
            let n = self.progress_chars.len().saturating_sub(2);
            match n {
                // We have no "current" entries, so simply skip drawing it
                0 => None,
                // We only have a single "current" entry, so choose this one
                1 => Some(1),
                // Pick a fine-grained entry, ranging from the last one (n) if the fractional part
                // of fill is 0 to the first one (1) if the fractional part of fill is almost 1.
                _ => Some(n.saturating_sub((fill.fract() * n as f32) as usize)),
            }
        } else {
            None
        };

        // Number of entirely empty clusters needed to fill the bar up to `width`.
        let bg = width
            .saturating_sub(entirely_filled)
            .saturating_sub(cur.is_some() as usize);
        let rest = RepeatedStringDisplay {
            str: &self.progress_chars[self.progress_chars.len() - 1],
            num: bg,
        };

        // Each segment is styled on its own so it emits its own reset.
        BarDisplay {
            filled: style.unwrap_or(&Style::new()).apply_to(FilledDisplay {
                chars: &self.progress_chars,
                filled: entirely_filled,
                cur,
            }),
            rest: alt_style.or(style).unwrap_or(&Style::new()).apply_to(rest),
        }
    }

    pub(crate) fn format_state(
        &self,
        state: &ProgressState,
        lines: &mut Vec<LineType>,
        target_width: u16,
    ) {
        let mut cur = String::new();
        let mut buf = String::new();
        let mut wide = None;

        let pos = state.pos();
        let len = state.len().unwrap_or(pos);
        for part in &self.template.parts {
            match part {
                TemplatePart::Placeholder {
                    key,
                    align,
                    width,
                    precision,
                    truncate,
                    style,
                    alt_style,
                } => {
                    buf.clear();
                    let mut padding_width = *width;
                    let custom = self.format_map.get(key.as_str());
                    match custom {
                        Some(CustomFormatKey::Normal(tracker)) => {
                            tracker.write(state, &mut TabRewriter(&mut buf, self.tab_width));
                        }
                        Some(CustomFormatKey::WidthAware(renderer)) => {
                            wide = Some(WideElement::Custom {
                                renderer: renderer.as_ref(),
                                align: *align,
                                max_width: *width,
                            });
                            padding_width = None;
                            buf.push('\x00');
                        }
                        None => match key.as_str() {
                            "wide_bar" => {
                                wide = Some(WideElement::Bar { style, alt_style });
                                buf.push('\x00');
                            }
                            "bar" => buf
                                .write_fmt(format_args!(
                                    "{}",
                                    self.format_bar(
                                        state.fraction(),
                                        width.unwrap_or(20) as usize,
                                        style.as_ref(),
                                        alt_style.as_ref(),
                                    )
                                ))
                                .unwrap(),
                            "spinner" => buf.push_str(self.current_tick_str(state)),
                            "wide_msg" => {
                                wide = Some(WideElement::Message { align });
                                buf.push('\x00');
                            }
                            "msg" => buf.push_str(state.message()),
                            "prefix" => buf.push_str(state.prefix.expanded()),
                            "pos" => buf.write_fmt(format_args!("{pos}")).unwrap(),
                            "human_pos" => {
                                buf.write_fmt(format_args!("{}", HumanCount(pos))).unwrap();
                            }
                            "len" => buf.write_fmt(format_args!("{len}")).unwrap(),
                            "human_len" => {
                                buf.write_fmt(format_args!("{}", HumanCount(len))).unwrap();
                            }
                            "percent" => buf
                                .write_fmt(format_args!(
                                    "{:.*}",
                                    precision.unwrap_or(0),
                                    state.fraction() * 100f32
                                ))
                                .unwrap(),
                            "percent_precise" => buf
                                .write_fmt(format_args!(
                                    "{:.*}",
                                    precision.unwrap_or(3),
                                    state.fraction() * 100f32
                                ))
                                .unwrap(),
                            "bytes" => buf.write_fmt(format_args!("{}", HumanBytes(pos))).unwrap(),
                            "total_bytes" => {
                                buf.write_fmt(format_args!("{}", HumanBytes(len))).unwrap();
                            }
                            "decimal_bytes" => buf
                                .write_fmt(format_args!("{}", DecimalBytes(pos)))
                                .unwrap(),
                            "decimal_total_bytes" => buf
                                .write_fmt(format_args!("{}", DecimalBytes(len)))
                                .unwrap(),
                            "binary_bytes" => {
                                buf.write_fmt(format_args!("{}", BinaryBytes(pos))).unwrap();
                            }
                            "binary_total_bytes" => {
                                buf.write_fmt(format_args!("{}", BinaryBytes(len))).unwrap();
                            }
                            "elapsed_precise" => buf
                                .write_fmt(format_args!("{}", FormattedDuration(state.elapsed())))
                                .unwrap(),
                            "elapsed" => buf
                                .write_fmt(format_args!("{:#}", HumanDuration(state.elapsed())))
                                .unwrap(),
                            "per_sec" => {
                                if let Some(width) = width {
                                    buf.write_fmt(format_args!(
                                        "{:.1$}/s",
                                        HumanFloatCount(state.per_sec()),
                                        *width as usize
                                    ))
                                    .unwrap();
                                } else {
                                    buf.write_fmt(format_args!(
                                        "{}/s",
                                        HumanFloatCount(state.per_sec())
                                    ))
                                    .unwrap();
                                }
                            }
                            "bytes_per_sec" => buf
                                .write_fmt(format_args!("{}/s", HumanBytes(state.per_sec() as u64)))
                                .unwrap(),
                            "decimal_bytes_per_sec" => buf
                                .write_fmt(format_args!(
                                    "{}/s",
                                    DecimalBytes(state.per_sec() as u64)
                                ))
                                .unwrap(),
                            "binary_bytes_per_sec" => buf
                                .write_fmt(format_args!(
                                    "{}/s",
                                    BinaryBytes(state.per_sec() as u64)
                                ))
                                .unwrap(),
                            "eta_precise" => buf
                                .write_fmt(format_args!("{}", FormattedDuration(state.eta())))
                                .unwrap(),
                            "eta" => buf
                                .write_fmt(format_args!("{:#}", HumanDuration(state.eta())))
                                .unwrap(),
                            "duration_precise" => buf
                                .write_fmt(format_args!("{}", FormattedDuration(state.duration())))
                                .unwrap(),
                            "duration" => buf
                                .write_fmt(format_args!("{:#}", HumanDuration(state.duration())))
                                .unwrap(),
                            _ => (),
                        },
                    }

                    // Built-in bars style their segments during rendering.
                    let style = match (custom, key.as_str()) {
                        (None, "bar" | "wide_bar") => None,
                        _ => style.as_ref(),
                    };

                    match padding_width {
                        Some(width) => {
                            let padded = PaddedStringDisplay {
                                str: &buf,
                                width: width as usize,
                                align: *align,
                                truncate: *truncate,
                            };
                            match style {
                                Some(s) => cur
                                    .write_fmt(format_args!("{}", s.apply_to(padded)))
                                    .unwrap(),
                                None => cur.write_fmt(format_args!("{padded}")).unwrap(),
                            }
                        }
                        None => match style {
                            Some(s) => cur.write_fmt(format_args!("{}", s.apply_to(&buf))).unwrap(),
                            None => cur.push_str(&buf),
                        },
                    }
                }
                TemplatePart::Literal(s) => cur.push_str(s.expanded()),
                TemplatePart::NewLine => {
                    self.push_line(lines, &mut cur, state, &mut buf, target_width, wide.take());
                }
            }
        }

        if !cur.is_empty() {
            self.push_line(lines, &mut cur, state, &mut buf, target_width, wide.take());
        }
    }

    /// This is used exclusively to add the bars built above to the lines to print
    fn push_line(
        &self,
        lines: &mut Vec<LineType>,
        cur: &mut String,
        state: &ProgressState,
        buf: &mut String,
        target_width: u16,
        wide: Option<WideElement<'_>>,
    ) {
        let expanded = match wide {
            Some(inner) => inner.expand(mem::take(cur), self, state, buf, target_width),
            None => mem::take(cur),
        };

        // If there are newlines, we need to split them up
        // and add the lines separately so that they're counted
        // correctly on re-render.
        for (i, line) in expanded.split('\n').enumerate() {
            // No newlines found in this case
            if i == 0 && line.len() == expanded.len() {
                lines.push(LineType::Bar(expanded));
                break;
            }

            lines.push(LineType::Bar(line.to_string()));
        }
    }
}

#[derive(Clone)]
pub(crate) enum CustomFormatKey {
    Normal(Box<dyn ProgressTracker>),
    WidthAware(Box<dyn WidthAwareProgressRenderer>),
}

impl CustomFormatKey {
    pub(crate) fn tick(&mut self, state: &ProgressState, now: Instant) {
        match self {
            Self::Normal(tracker) => tracker.tick(state, now),
            Self::WidthAware(renderer) => renderer.tick(state, now),
        }
    }

    pub(crate) fn reset(&mut self, state: &ProgressState, now: Instant) {
        match self {
            Self::Normal(tracker) => tracker.reset(state, now),
            Self::WidthAware(renderer) => renderer.reset(state, now),
        }
    }
}

struct TabRewriter<'a>(&'a mut dyn fmt::Write, usize);

impl Write for TabRewriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0
            .write_str(s.replace('\t', &" ".repeat(self.1)).as_str())
    }
}

#[derive(Clone, Copy)]
enum WideElement<'a> {
    Bar {
        style: &'a Option<Style>,
        alt_style: &'a Option<Style>,
    },
    Message {
        align: &'a Alignment,
    },
    Custom {
        renderer: &'a dyn WidthAwareProgressRenderer,
        align: Alignment,
        max_width: Option<u16>,
    },
}

impl WideElement<'_> {
    fn expand(
        self,
        cur: String,
        style: &ProgressStyle,
        state: &ProgressState,
        buf: &mut String,
        width: u16,
    ) -> String {
        let left =
            (width as usize).saturating_sub(match cur.lines().find(|line| line.contains('\x00')) {
                Some(line) => WIDTH.ansi_str(&line.replace('\x00', "")),
                None => WIDTH.ansi_str(&cur),
            });
        match self {
            Self::Bar {
                style: bar_style,
                alt_style,
            } => cur.replace(
                '\x00',
                &format!(
                    "{}",
                    style.format_bar(
                        state.fraction(),
                        left,
                        bar_style.as_ref(),
                        alt_style.as_ref(),
                    )
                ),
            ),
            WideElement::Message { align } => {
                let fitted = PaddedStringDisplay::fit(state.message(), left, *align);

                let trimmed = match cur.as_bytes().last() == Some(&b'\x00') {
                    true => fitted.trim_end(),
                    false => &fitted,
                };

                cur.replace('\x00', trimmed)
            }
            Self::Custom {
                renderer,
                align,
                max_width,
            } => {
                let width = left.min(max_width.map_or(left, usize::from));
                buf.clear();
                renderer.write(state, width, &mut TabRewriter(buf, style.tab_width));
                let fitted = PaddedStringDisplay::fit(buf, width, align);
                cur.replace('\x00', &fitted)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Template {
    parts: Vec<TemplatePart>,
}

impl Template {
    pub fn set_tab_width(&mut self, new_tab_width: usize) {
        for part in &mut self.parts {
            if let TemplatePart::Literal(s) = part {
                s.set_tab_width(new_tab_width);
            }
        }
    }

    fn validate_width_aware_keys(
        &self,
        format_map: &HashMap<&'static str, CustomFormatKey>,
    ) -> Result<(), TemplateError> {
        let lines = self
            .parts
            .split(|part| matches!(part, TemplatePart::NewLine));
        for (line, parts) in lines.enumerate() {
            let mut first_wide: Option<(&str, bool)> = None;
            for part in parts {
                let TemplatePart::Placeholder { key, .. } = part else {
                    continue;
                };
                let key = key.as_str();
                let custom = match format_map.get(key) {
                    Some(CustomFormatKey::WidthAware(_)) => true,
                    // Handle user overriding meaning of 'wide_bar' or 'wide_msg'
                    None if matches!(key, "wide_bar" | "wide_msg") => false,
                    _ => continue,
                };

                match first_wide {
                    Some((first, first_custom)) if first_custom || custom => {
                        return Err(TemplateError {
                            kind: TemplateErrorKind::ConflictingWideKeys {
                                line: line + 1,
                                first: first.into(),
                                second: key.into(),
                            },
                        });
                    }
                    None => first_wide = Some((key, custom)),
                    _ => (),
                }
            }
        }
        Ok(())
    }
}

impl FromStr for Template {
    type Err = TemplateError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let tab_width = DEFAULT_TAB_WIDTH;

        use State::*;
        let (mut state, mut parts, mut buf) = (Literal, vec![], String::new());
        for c in s.chars() {
            let new = match (state, c) {
                (Literal, '{') => (MaybeOpen, None),
                (Literal, '\n') => {
                    if !buf.is_empty() {
                        parts.push(TemplatePart::Literal(TabExpandedString::new(
                            mem::take(&mut buf).into(),
                            tab_width,
                        )));
                    }
                    parts.push(TemplatePart::NewLine);
                    (Literal, None)
                }
                (Literal, '}') => (DoubleClose, Some('}')),
                (Literal, c) => (Literal, Some(c)),
                (DoubleClose, '}') => (Literal, None),
                (MaybeOpen, '{') => (Literal, Some('{')),
                (MaybeOpen | Key, c) if c.is_ascii_whitespace() => {
                    // If we find whitespace where the variable key is supposed to go,
                    // backtrack and act as if this was a literal. In `MaybeOpen`, `buf`
                    // still holds the literal text before the `{`; in `Key`, that text
                    // was already flushed and `buf` holds the key read so far.
                    let mut new = match state {
                        MaybeOpen => mem::take(&mut buf),
                        _ => String::new(),
                    };
                    new.push('{');
                    new.push_str(&buf);
                    new.push(c);
                    buf.clear();
                    parts.push(TemplatePart::Literal(TabExpandedString::new(
                        new.into(),
                        tab_width,
                    )));
                    (Literal, None)
                }
                (MaybeOpen, c) if c != '}' && c != ':' => (Key, Some(c)),
                (Key, c) if c != '}' && c != ':' => (Key, Some(c)),
                (Key, ':') => (Align, None),
                (Key, '}') => (Literal, None),
                (Key, '!') if !buf.is_empty() => {
                    parts.push(TemplatePart::Placeholder {
                        key: mem::take(&mut buf),
                        align: Alignment::Left,
                        width: None,
                        precision: None,
                        truncate: true,
                        style: None,
                        alt_style: None,
                    });
                    (Width, None)
                }
                (Align, c) if c == '<' || c == '^' || c == '>' => {
                    if let Some(TemplatePart::Placeholder { align, .. }) = parts.last_mut() {
                        match c {
                            '<' => *align = Alignment::Left,
                            '^' => *align = Alignment::Center,
                            '>' => *align = Alignment::Right,
                            _ => (),
                        }
                    }

                    (Width, None)
                }
                // Width and precision are limited to `u16`, like the arguments of Rust's own
                // formatting machinery; anything larger can't be parsed or rendered.
                (st @ (Align | Width), c @ '0'..='9') if !fits_u16(&buf, c) => {
                    return Err(TemplateError::syntax(st, Some(c)))
                }
                (Align, c @ '0'..='9') => (Width, Some(c)),
                (Align | Width, '!') => {
                    if let Some(TemplatePart::Placeholder { truncate, .. }) = parts.last_mut() {
                        *truncate = true;
                    }
                    (Width, None)
                }
                (Align | Width, '.') => (Dot, None),
                (Align, '}') => (Literal, None),
                (Width, c @ '0'..='9') => (Width, Some(c)),
                (Width, '}') => (Literal, None),
                // A dot is ambiguous until the next character: digits mean precision,
                // while anything else starts the first style.
                (Dot, '}') => (Literal, None),
                (st @ (Dot | Precision), c @ '0'..='9') if !fits_u16(&buf, c) => {
                    return Err(TemplateError::syntax(st, Some(c)))
                }
                (Dot, c @ '0'..='9') => (Precision, Some(c)),
                (Dot, c) => (FirstStyle, Some(c)),
                (Precision, '}') => (Literal, None),
                (Precision, c @ '0'..='9') => (Precision, Some(c)),
                // A second dot ends the precision and starts the first style.
                (Precision, '.') => (FirstStyle, None),
                (Precision, c) => return Err(TemplateError::syntax(Precision, Some(c))),
                (FirstStyle, '/') => (AltStyle, None),
                (FirstStyle, '}') => (Literal, None),
                (FirstStyle, c) => (FirstStyle, Some(c)),
                (AltStyle, '}') => (Literal, None),
                (AltStyle, c) => (AltStyle, Some(c)),
                (st, c) => return Err(TemplateError::syntax(st, Some(c))),
            };

            match (state, new.0) {
                (MaybeOpen, Key) if !buf.is_empty() => parts.push(TemplatePart::Literal(
                    TabExpandedString::new(mem::take(&mut buf).into(), tab_width),
                )),
                (Key, Align | Literal) if !buf.is_empty() => {
                    parts.push(TemplatePart::Placeholder {
                        key: mem::take(&mut buf),
                        align: Alignment::Left,
                        width: None,
                        precision: None,
                        truncate: false,
                        style: None,
                        alt_style: None,
                    });
                }
                // Width digits are still in `buf` when a dot arrives, so flush them
                // before the same buffer collects precision digits.
                (Width, Dot | FirstStyle | Literal) if !buf.is_empty() => {
                    if let Some(TemplatePart::Placeholder { width, .. }) = parts.last_mut() {
                        *width = Some(buf.parse().unwrap());
                        buf.clear();
                    }
                }
                // Precision digits end at the closing brace or at the second dot
                // that starts the first style.
                (Precision, FirstStyle | Literal) if !buf.is_empty() => {
                    if let Some(TemplatePart::Placeholder { precision, .. }) = parts.last_mut() {
                        *precision = Some(buf.parse().unwrap());
                        buf.clear();
                    }
                }
                (FirstStyle, AltStyle | Literal) if !buf.is_empty() => {
                    if let Some(TemplatePart::Placeholder { style, .. }) = parts.last_mut() {
                        *style = Some(Style::from_dotted_str(&buf));
                        buf.clear();
                    }
                }
                (AltStyle, Literal) if !buf.is_empty() => {
                    if let Some(TemplatePart::Placeholder { alt_style, .. }) = parts.last_mut() {
                        *alt_style = Some(Style::from_dotted_str(&buf));
                        buf.clear();
                    }
                }
                (_, _) => (),
            }

            state = new.0;
            if let Some(c) = new.1 {
                buf.push(c);
            }
        }

        match state {
            Literal | DoubleClose => {
                if !buf.is_empty() {
                    parts.push(TemplatePart::Literal(TabExpandedString::new(
                        buf.into(),
                        tab_width,
                    )));
                }
                Ok(Self { parts })
            }
            _ => Err(TemplateError::syntax(state, None)),
        }
    }
}

/// Whether appending the digit `c` to the digits in `buf` still fits in a `u16`.
fn fits_u16(buf: &str, c: char) -> bool {
    let Some(digit) = c.to_digit(10) else {
        return false;
    };

    // `buf` is still empty when the first digit arrives.
    let current = if buf.is_empty() {
        0
    } else {
        match u16::from_str(buf) {
            Ok(n) => n,
            Err(_) => return false,
        }
    };

    let Some(shifted) = current.checked_mul(10) else {
        return false;
    };
    shifted.checked_add(digit as u16).is_some()
}

/// An error in template syntax or width-aware placeholder usage.
#[derive(Debug, PartialEq, Eq)]
pub struct TemplateError {
    kind: TemplateErrorKind,
}

impl TemplateError {
    fn syntax(state: State, next: Option<char>) -> Self {
        Self {
            kind: TemplateErrorKind::Syntax { state, next },
        }
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            TemplateErrorKind::Syntax {
                state,
                next: Some(c),
            } => write!(
                f,
                "TemplateError: unexpected character {c:?} in state {state:?}"
            ),
            TemplateErrorKind::Syntax { state, next: None } => write!(
                f,
                "TemplateError: unexpected end of template in state {state:?}"
            ),
            TemplateErrorKind::ConflictingWideKeys {
                line,
                first,
                second,
            } => write!(
                f,
                "TemplateError: {{{first}}} and {{{second}}} both use the remaining width on line {line}"
            ),
        }
    }
}

impl std::error::Error for TemplateError {}

#[derive(Debug, PartialEq, Eq)]
enum TemplateErrorKind {
    Syntax {
        state: State,
        next: Option<char>,
    },
    ConflictingWideKeys {
        line: usize,
        first: Box<str>,
        second: Box<str>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TemplatePart {
    Literal(TabExpandedString),
    Placeholder {
        key: String,
        align: Alignment,
        width: Option<u16>,
        precision: Option<usize>,
        truncate: bool,
        style: Option<Style>,
        alt_style: Option<Style>,
    },
    NewLine,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum State {
    Literal,
    MaybeOpen,
    DoubleClose,
    Key,
    Align,
    Width,
    Dot,
    Precision,
    FirstStyle,
    AltStyle,
}

struct BarDisplay<'a> {
    filled: console::StyledObject<FilledDisplay<'a>>,
    rest: console::StyledObject<RepeatedStringDisplay<'a>>,
}

impl fmt::Display for BarDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.filled.fmt(f)?;
        self.rest.fmt(f)
    }
}

/// The filled clusters of a progress bar, plus the partially-filled one.
struct FilledDisplay<'a> {
    chars: &'a [Box<str>],
    filled: usize,
    cur: Option<usize>,
}

impl fmt::Display for FilledDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for _ in 0..self.filled {
            f.write_str(&self.chars[0])?;
        }
        if let Some(cur) = self.cur {
            f.write_str(&self.chars[cur])?;
        }
        Ok(())
    }
}

struct RepeatedStringDisplay<'a> {
    str: &'a str,
    num: usize,
}

impl fmt::Display for RepeatedStringDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for _ in 0..self.num {
            f.write_str(self.str)?;
        }
        Ok(())
    }
}

struct PaddedStringDisplay<'a> {
    str: &'a str,
    width: usize,
    align: Alignment,
    truncate: bool,
}

impl<'a> PaddedStringDisplay<'a> {
    /// Fits text to `width` columns, padding after clipping if needed.
    ///
    /// `Display::fmt` pads short input and writes clipped text directly, so
    /// clipping a wide character can leave unused columns.
    fn fit(str: &'a str, width: usize, align: Alignment) -> String {
        let mut display = Self {
            str,
            width,
            align,
            truncate: true,
        };
        let mut fitted = display.to_string();

        // Clipping uses individual character widths. A retained sequence can
        // still be wider when measured as a string, so narrow the window.
        let mut cols = WIDTH.ansi_str(&fitted);
        while cols > width {
            display.width = display.width.saturating_sub(cols - width);
            if display.width == 0 {
                return " ".repeat(width);
            }
            fitted = display.to_string();
            cols = WIDTH.ansi_str(&fitted);
        }

        if cols < width {
            // A wide character straddling the clipping boundary can leave a gap.
            return PaddedStringDisplay {
                str: &fitted,
                width,
                align,
                truncate: false,
            }
            .to_string();
        }

        fitted
    }
}

impl fmt::Display for PaddedStringDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cols = WIDTH.ansi_str(self.str);
        let excess = cols.saturating_sub(self.width);
        if excess > 0 && !self.truncate {
            return f.write_str(self.str);
        } else if excess > 0 {
            let (start, end) = match self.align {
                Alignment::Left => (0, cols - excess),
                Alignment::Right => (excess, cols),
                Alignment::Center => (excess / 2, cols - excess.saturating_sub(excess / 2)),
            };
            return write_ansi_range(f, self.str, start, end);
        }

        let diff = self.width.saturating_sub(cols);
        let (left_pad, right_pad) = match self.align {
            Alignment::Left => (0, diff),
            Alignment::Right => (diff, 0),
            Alignment::Center => (diff / 2, diff.saturating_sub(diff / 2)),
        };

        for _ in 0..left_pad {
            f.write_char(' ')?;
        }
        f.write_str(self.str)?;
        for _ in 0..right_pad {
            f.write_char(' ')?;
        }
        Ok(())
    }
}

/// Write the visible text between start and end. The ansi escape
/// sequences are written unchanged.
pub fn write_ansi_range(
    formatter: &mut Formatter,
    text: &str,
    start: usize,
    end: usize,
) -> fmt::Result {
    let mut pos = 0;
    for (s, is_ansi) in AnsiCodeIterator::new(text) {
        if is_ansi {
            formatter.write_str(s)?;
            continue;
        } else if pos >= end {
            continue;
        }

        for c in s.chars() {
            let c_width = WIDTH.char(c);
            if start <= pos && pos + c_width <= end {
                formatter.write_char(c)?;
            }
            pos += c_width;
            if pos > end {
                // no need to iterate over the rest of s
                break;
            }
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq, Debug, Copy, Clone)]
enum Alignment {
    Left,
    Center,
    Right,
}

/// Trait for defining stateful or stateless formatters
pub trait ProgressTracker: Send + Sync {
    /// Creates a new instance of the progress tracker
    fn clone_box(&self) -> Box<dyn ProgressTracker>;
    /// Notifies the progress tracker of a tick event
    fn tick(&mut self, state: &ProgressState, now: Instant);
    /// Notifies the progress tracker of a reset event
    fn reset(&mut self, state: &ProgressState, now: Instant);
    /// Provides access to the progress bar display buffer for custom messages
    fn write(&self, state: &ProgressState, w: &mut dyn fmt::Write);
}

impl Clone for Box<dyn ProgressTracker> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

impl<F> ProgressTracker for F
where
    F: Fn(&ProgressState, &mut dyn fmt::Write) + Send + Sync + Clone + 'static,
{
    fn clone_box(&self) -> Box<dyn ProgressTracker> {
        Box::new(self.clone())
    }

    fn tick(&mut self, _: &ProgressState, _: Instant) {}

    fn reset(&mut self, _: &ProgressState, _: Instant) {}

    fn write(&self, state: &ProgressState, w: &mut dyn fmt::Write) {
        (self)(state, w);
    }
}

/// Trait for defining width-aware stateful or stateless formatters
pub trait WidthAwareProgressRenderer: Send + Sync {
    /// Creates a new instance of the progress tracker
    fn clone_box(&self) -> Box<dyn WidthAwareProgressRenderer>;
    /// Notifies the progress tracker of a tick event
    fn tick(&mut self, state: &ProgressState, now: Instant);
    /// Notifies the progress tracker of a reset event
    fn reset(&mut self, state: &ProgressState, now: Instant);
    /// Writes a single line of output with `width` available terminal columns.
    fn write(&self, state: &ProgressState, width: usize, w: &mut dyn fmt::Write);
}

impl Clone for Box<dyn WidthAwareProgressRenderer> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

impl<F> WidthAwareProgressRenderer for F
where
    F: Fn(&ProgressState, usize, &mut dyn fmt::Write) + Send + Sync + Clone + 'static,
{
    fn clone_box(&self) -> Box<dyn WidthAwareProgressRenderer> {
        Box::new(self.clone())
    }

    fn tick(&mut self, _: &ProgressState, _: Instant) {}

    fn reset(&mut self, _: &ProgressState, _: Instant) {}

    fn write(&self, state: &ProgressState, width: usize, w: &mut dyn fmt::Write) {
        (self)(state, width, w);
    }
}

#[cfg(feature = "unicode-segmentation")]
fn segment(s: &str) -> Vec<Box<str>> {
    UnicodeSegmentation::graphemes(s, true)
        .map(|s| s.into())
        .collect()
}

#[cfg(not(feature = "unicode-segmentation"))]
fn segment(s: &str) -> Vec<Box<str>> {
    s.chars().map(|x| x.to_string().into()).collect()
}

/// finds the unicode-aware width of the passed grapheme clusters
/// panics on an empty parameter, or if the characters are not equal-width
fn width(c: &[Box<str>]) -> usize {
    c.iter()
        .map(|s| WIDTH.str(s.as_ref()))
        .fold(None, |acc, new| {
            match acc {
                None => return Some(new),
                Some(old) => assert_eq!(old, new, "got passed un-equal width progress characters"),
            }
            acc
        })
        .unwrap()
}

pub(crate) static WIDTH: Width = Width::new();

/// Helper for calculating text width.
///
/// This structure encapsulates width calculation logic, allowing configuration
/// of how ambiguous-width characters are treated.
pub struct Width {
    #[cfg(feature = "unicode-width")]
    is_cjk: AtomicBool,
}

impl Width {
    const fn new() -> Self {
        Self {
            #[cfg(feature = "unicode-width")]
            is_cjk: AtomicBool::new(false),
        }
    }

    #[cfg(feature = "unicode-width")]
    fn is_cjk(&self) -> bool {
        self.is_cjk.load(Ordering::Relaxed) || WIDTH.is_cjk.load(Ordering::Relaxed)
    }

    #[cfg(feature = "unicode-width")]
    pub(crate) fn char(&self, c: char) -> usize {
        match self.is_cjk() {
            true => c.width_cjk(),
            false => c.width(),
        }
        .unwrap_or(0) // Make control characters zero-width.
    }

    #[cfg(not(feature = "unicode-width"))]
    #[inline]
    pub(crate) fn char(&self, _c: char) -> usize {
        1
    }

    #[cfg(feature = "unicode-width")]
    pub(crate) fn str(&self, s: &str) -> usize {
        match self.is_cjk() {
            true => UnicodeWidthStr::width_cjk(s),
            false => UnicodeWidthStr::width(s),
        }
    }

    #[cfg(not(feature = "unicode-width"))]
    #[inline]
    pub(crate) fn str(&self, s: &str) -> usize {
        s.chars().count()
    }

    #[cfg(feature = "unicode-width")]
    pub(crate) fn ansi_str(&self, s: &str) -> usize {
        let mut width = 0;
        for (chunk, is_ansi) in AnsiCodeIterator::new(s) {
            if !is_ansi {
                width += match self.is_cjk() {
                    true => UnicodeWidthStr::width_cjk(chunk),
                    false => UnicodeWidthStr::width(chunk),
                };
            }
        }
        width
    }

    #[cfg(not(feature = "unicode-width"))]
    #[inline]
    pub(crate) fn ansi_str(&self, s: &str) -> usize {
        measure_text_width(s)
    }

    /// Set to use the alternate width calculation more suited to CJK contexts.
    /// This is primarily about the [UAX#11] ambiguous characters being treated
    /// as wide (CJK), but not limited to.
    /// Please also see the ["cjk" feature flag of the `unicode-width`].
    ///
    /// ["cjk" feature flag of the `unicode-width`]: https://docs.rs/unicode-width/latest/unicode_width/#cjk-feature-flag
    /// [UAX#11]: https://www.unicode.org/reports/tr11/
    #[cfg(feature = "unicode-width")]
    pub fn set_default_cjk(is_cjk: bool) {
        WIDTH.is_cjk.store(is_cjk, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::state::{AtomicPosition, ProgressState};

    use console::{set_colors_enabled, set_colors_enabled_stderr};
    use std::sync::Mutex;

    #[test]
    fn test_stateful_tracker() {
        #[derive(Debug, Clone)]
        struct TestTracker(Arc<Mutex<String>>);

        impl ProgressTracker for TestTracker {
            fn clone_box(&self) -> Box<dyn ProgressTracker> {
                Box::new(self.clone())
            }

            fn tick(&mut self, state: &ProgressState, _: Instant) {
                let mut m = self.0.lock().unwrap();
                m.clear();
                m.push_str(format!("{} {}", state.len().unwrap(), state.pos()).as_str());
            }

            fn reset(&mut self, _state: &ProgressState, _: Instant) {
                let mut m = self.0.lock().unwrap();
                m.clear();
            }

            fn write(&self, _state: &ProgressState, w: &mut dyn fmt::Write) {
                w.write_str(self.0.lock().unwrap().as_str()).unwrap();
            }
        }

        use crate::ProgressBar;

        let pb = ProgressBar::new(1);
        pb.set_style(
            ProgressStyle::with_template("{{ {foo} }}")
                .unwrap()
                .with_key("foo", TestTracker(Arc::new(Mutex::new(String::default()))))
                .progress_chars("#>-"),
        );

        let mut buf = Vec::new();
        let style = pb.clone().style();

        style.format_state(&pb.state().state, &mut buf, 16);
        assert_eq!(&buf[0], "{  }");
        buf.clear();
        pb.inc(1);
        style.format_state(&pb.state().state, &mut buf, 16);
        assert_eq!(&buf[0], "{ 1 1 }");
        pb.reset();
        buf.clear();
        style.format_state(&pb.state().state, &mut buf, 16);
        assert_eq!(&buf[0], "{  }");
        pb.finish_and_clear();
    }

    #[test]
    fn overridden_bar_keys_use_placeholder_style() {
        set_colors_enabled(true);

        let style = ProgressStyle::with_template("{bar:.red} [{wide_bar:.green}]")
            .unwrap()
            .with_key("bar", |_: &ProgressState, out: &mut dyn Write| {
                out.write_char('X').unwrap();
            })
            .with_width_aware_key("wide_bar", |_: &ProgressState, _, out: &mut dyn Write| {
                out.write_char('Y').unwrap();
            })
            .unwrap();
        let state = ProgressState::new(Some(10), Arc::new(AtomicPosition::new()));
        let mut lines = Vec::new();

        style.format_state(&state, &mut lines, 8);
        assert_eq!(&lines[0], "\x1b[31mX\x1b[0m [\x1b[32mY   \x1b[0m]");
    }

    use crate::state::TabExpandedString;

    #[test]
    fn test_expand_template() {
        const WIDTH: u16 = 80;
        let pos = Arc::new(AtomicPosition::new());
        let state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let mut style = ProgressStyle::default_bar();
        style.format_map.insert(
            "foo",
            CustomFormatKey::Normal(Box::new(|_: &ProgressState, w: &mut dyn Write| {
                write!(w, "FOO").unwrap()
            })),
        );
        style.format_map.insert(
            "bar",
            CustomFormatKey::Normal(Box::new(|_: &ProgressState, w: &mut dyn Write| {
                write!(w, "BAR").unwrap()
            })),
        );

        style.template = Template::from_str("{{ {foo} {bar} }}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "{ FOO BAR }");

        buf.clear();
        style.template = Template::from_str(r#"{ "foo": "{foo}", "bar": {bar} }"#).unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], r#"{ "foo": "FOO", "bar": BAR }"#);
    }

    #[test]
    fn test_expand_template_literal_before_brace_space() {
        const WIDTH: u16 = 80;
        let pos = Arc::new(AtomicPosition::new());
        let state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let mut style = ProgressStyle::default_bar();
        style.format_map.insert(
            "foo",
            CustomFormatKey::Normal(Box::new(|_: &ProgressState, w: &mut dyn Write| {
                write!(w, "FOO").unwrap()
            })),
        );

        style.template = Template::from_str("Log { level: {foo} }").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "Log { level: FOO }");

        buf.clear();
        style.template = Template::from_str("Log {level {foo}}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "Log {level FOO}");
    }

    #[test]
    fn test_expand_template_unclosed_eof() {
        assert_eq!(
            Template::from_str("Log {").unwrap_err(),
            TemplateError::syntax(State::MaybeOpen, None)
        );
        assert_eq!(
            Template::from_str("{").unwrap_err(),
            TemplateError::syntax(State::MaybeOpen, None)
        );
        assert_eq!(
            Template::from_str("{foo} {").unwrap_err(),
            TemplateError::syntax(State::MaybeOpen, None)
        );
        assert_eq!(
            Template::from_str("Log {unclosed").unwrap_err(),
            TemplateError::syntax(State::Key, None)
        );
        assert_eq!(
            Template::from_str("{unclosed").unwrap_err(),
            TemplateError::syntax(State::Key, None)
        );
        assert_eq!(
            Template::from_str("{foo:").unwrap_err(),
            TemplateError::syntax(State::Align, None)
        );
        assert_eq!(
            Template::from_str("{foo:5").unwrap_err(),
            TemplateError::syntax(State::Width, None)
        );
        assert_eq!(
            Template::from_str("{foo:.red").unwrap_err(),
            TemplateError::syntax(State::FirstStyle, None)
        );
        assert_eq!(
            Template::from_str("{foo:.red/blue").unwrap_err(),
            TemplateError::syntax(State::AltStyle, None)
        );

        let err = Template::from_str("Log {").unwrap_err();
        assert_eq!(
            err.to_string(),
            "TemplateError: unexpected end of template in state MaybeOpen"
        );

        assert!(ProgressStyle::with_template("Log {").is_err());
        assert!(ProgressStyle::with_template("{").is_err());
        assert!(ProgressStyle::with_template("{unclosed").is_err());
    }

    #[test]
    fn test_expand_template_out_of_range_numbers() {
        assert_eq!(
            Template::from_str("{msg:65536}").unwrap_err(),
            TemplateError::syntax(State::Width, Some('6'))
        );
        assert_eq!(
            Template::from_str("{percent:.65536}").unwrap_err(),
            TemplateError::syntax(State::Precision, Some('6'))
        );
    }

    #[test]
    fn test_expand_template_trailing_closing_brace() {
        const WIDTH: u16 = 80;
        let pos = Arc::new(AtomicPosition::new());
        let state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let mut style = ProgressStyle::default_bar();
        style.template = Template::from_str("foo}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "foo}");

        buf.clear();
        style.template = Template::from_str("foo}}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "foo}");
    }

    #[test]
    fn test_expand_template_flags() {
        set_colors_enabled(true);

        const WIDTH: u16 = 80;
        let pos = Arc::new(AtomicPosition::new());
        let state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let mut style = ProgressStyle::default_bar();
        style.format_map.insert(
            "foo",
            CustomFormatKey::Normal(Box::new(|_: &ProgressState, w: &mut dyn Write| {
                write!(w, "XXX").unwrap()
            })),
        );

        style.template = Template::from_str("{foo:5}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "XXX  ");

        buf.clear();
        style.template = Template::from_str("{foo:.red.on_blue}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "\u{1b}[31m\u{1b}[44mXXX\u{1b}[0m");

        buf.clear();
        style.template = Template::from_str("{foo:^5.red.on_blue}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "\u{1b}[31m\u{1b}[44m XXX \u{1b}[0m");

        buf.clear();
        style.template = Template::from_str("{foo:^5.red.on_blue/green.on_cyan}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "\u{1b}[31m\u{1b}[44m XXX \u{1b}[0m");
    }

    #[test]
    fn test_stderr_colors() {
        set_colors_enabled(true);
        set_colors_enabled_stderr(false);

        const WIDTH: u16 = 80;
        let pos = Arc::new(AtomicPosition::new());
        let state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let mut style = ProgressStyle::default_bar();
        style.format_map.insert(
            "foo",
            CustomFormatKey::Normal(Box::new(|_: &ProgressState, w: &mut dyn Write| {
                write!(w, "XXX").unwrap()
            })),
        );

        style.template = Template::from_str("{foo:.red.on_blue}").unwrap();
        style.set_for_stderr();

        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "XXX", "colors should be disabled");
    }

    #[test]
    fn align_truncation() {
        const WIDTH: u16 = 10;
        let pos = Arc::new(AtomicPosition::new());
        let mut state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let style = ProgressStyle::with_template("{wide_msg}").unwrap();
        state.message = TabExpandedString::NoTabs("abcdefghijklmnopqrst".into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "abcdefghij");

        buf.clear();
        let style = ProgressStyle::with_template("{wide_msg:>}").unwrap();
        state.message = TabExpandedString::NoTabs("abcdefghijklmnopqrst".into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "klmnopqrst");

        buf.clear();
        let style = ProgressStyle::with_template("{wide_msg:^}").unwrap();
        state.message = TabExpandedString::NoTabs("abcdefghijklmnopqrst".into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "fghijklmno");
    }

    #[test]
    fn width_aware_key_rejects_other_wide_placeholders_on_its_line() {
        for (template, first, second) in [
            ("header\n{wide_bar} {custom}", "wide_bar", "custom"),
            ("header\n{custom} {wide_msg}", "custom", "wide_msg"),
            ("header\n{custom} {custom}", "custom", "custom"),
        ] {
            let err = ProgressStyle::with_template(template)
                .unwrap()
                .with_width_aware_key("custom", |_: &ProgressState, _, _: &mut dyn Write| {})
                .err()
                .unwrap();
            assert_eq!(
                err.to_string(),
                format!(
                    "TemplateError: {{{first}}} and {{{second}}} both use the remaining width on line 2"
                )
            );
        }
    }

    #[test]
    fn changing_template_respects_width_aware_registrations() {
        let render = |_: &ProgressState, _, _: &mut dyn Write| {};
        let style = ProgressStyle::default_spinner()
            .with_width_aware_key("first", render)
            .unwrap()
            .with_width_aware_key("second", render)
            .unwrap();

        let style = style
            .template("{first}\n{second}\n{wide_bar} {wide_msg}")
            .unwrap();
        assert!(style.template("{first} {second}").is_err());
    }

    #[test]
    fn width_aware_key_can_share_a_line_with_an_overridden_wide_bar() {
        let state = ProgressState::new(Some(10), Arc::new(AtomicPosition::new()));
        let style = ProgressStyle::with_template("{wide_bar} [{custom}]")
            .unwrap()
            .with_key("wide_bar", |_: &ProgressState, w: &mut dyn Write| {
                w.write_str("fixed").unwrap();
            })
            .with_width_aware_key("custom", |_: &ProgressState, width, w: &mut dyn Write| {
                assert_eq!(width, 4);
                w.write_char('x').unwrap();
            })
            .unwrap();

        let mut lines = Vec::new();
        style.format_state(&state, &mut lines, 12);
        assert_eq!(&lines[0], "fixed [x   ]");
    }

    #[test]
    fn width_aware_key_fits_allocation() {
        let state = ProgressState::new(Some(10), Arc::new(AtomicPosition::new()));

        for (template, rendered, allocation, expected) in [
            ("[{custom}]", "x", 5, "[x    ]"),
            ("[{custom:^}]", "ab", 5, "[ ab  ]"),
            ("[{custom:>}]", "x", 5, "[    x]"),
            ("[{custom:^}]", "abcdefgh", 5, "[bcdef]"),
            ("[{custom:>}]", "abcdefg", 5, "[cdefg]"),
            (
                "[{custom:3}]",
                "\x1b[31mabcdef\x1b[0m",
                3,
                "[\x1b[31mabc\x1b[0m]",
            ),
            ("[{custom:9}]", "x", 5, "[x    ]"),
            ("[{custom:0}]", "x", 0, "[]"),
        ] {
            let style = ProgressStyle::with_template(template)
                .unwrap()
                .with_width_aware_key(
                    "custom",
                    move |_: &ProgressState, width, w: &mut dyn Write| {
                        assert_eq!(width, allocation, "{template}");
                        w.write_str(rendered).unwrap();
                    },
                )
                .unwrap();
            let mut lines = Vec::new();
            style.format_state(&state, &mut lines, 7);
            assert_eq!(&lines[0], expected, "{template}");
        }
    }

    #[cfg(feature = "unicode-width")]
    #[test]
    fn width_aware_key_pads_after_clipping_wide_characters() {
        let state = ProgressState::new(Some(10), Arc::new(AtomicPosition::new()));

        for (rendered, target_width, expected) in [("a界b", 4, "[a ]"), ("🖼️ab", 3, "[ ]")] {
            let style = ProgressStyle::with_template("[{custom}]")
                .unwrap()
                .with_width_aware_key("custom", move |_: &ProgressState, _, w: &mut dyn Write| {
                    w.write_str(rendered).unwrap()
                })
                .unwrap();
            let mut lines = Vec::new();
            style.format_state(&state, &mut lines, target_width);
            assert_eq!(&lines[0], expected, "{rendered}");
        }
    }

    #[cfg(feature = "unicode-width")]
    #[test]
    fn combining_diacritical_truncation() {
        const WIDTH: u16 = 10;
        let pos = Arc::new(AtomicPosition::new());
        let mut state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let style = ProgressStyle::with_template("{wide_msg}").unwrap();
        state.message = TabExpandedString::NoTabs("abcdefghij\u{0308}klmnopqrst".into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "abcdefghij\u{0308}");
    }

    #[cfg(feature = "unicode-width")]
    #[test]
    fn wide_message_fits_allocation_after_clipping() {
        let mut state = ProgressState::new(Some(10), Arc::new(AtomicPosition::new()));

        for (template, message, width, expected) in [
            ("{wide_msg}]", "a界b", 3, "a ]"),
            ("{wide_msg}]", "🖼️ab", 2, " ]"),
            ("{wide_msg}", "a界b", 2, "a"),
        ] {
            let style = ProgressStyle::with_template(template).unwrap();
            state.message = TabExpandedString::NoTabs(message.into());
            let mut lines = Vec::new();
            style.format_state(&state, &mut lines, width);
            assert_eq!(&lines[0], expected, "{template} with {message}");
        }
    }

    #[test]
    fn color_align_truncation() {
        let red = "\x1b[31m";
        let green = "\x1b[32m";
        let blue = "\x1b[34m";
        let yellow = "\x1b[33m";
        let magenta = "\x1b[35m";
        let cyan = "\x1b[36m";
        let white = "\x1b[37m";

        let bold = "\x1b[1m";
        let underline = "\x1b[4m";
        let reset = "\x1b[0m";
        let message = format!(
            "{bold}{red}Hello,{reset} {green}{underline}Rustacean!{reset} {yellow}This {blue}is {magenta}a {cyan}multi-colored {white}string.{reset}"
        );

        const WIDTH: u16 = 10;
        let pos = Arc::new(AtomicPosition::new());
        let mut state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let style = ProgressStyle::with_template("{wide_msg}").unwrap();
        state.message = TabExpandedString::NoTabs(message.clone().into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(
            &buf[0],
            format!("{bold}{red}Hello,{reset} {green}{underline}Rus{reset}{yellow}{blue}{magenta}{cyan}{white}{reset}").as_str()
        );

        buf.clear();
        let style = ProgressStyle::with_template("{wide_msg:>}").unwrap();
        state.message = TabExpandedString::NoTabs(message.clone().into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], format!("{bold}{red}{reset}{green}{underline}{reset}{yellow}{blue}{magenta}{cyan}ed {white}string.{reset}").as_str());

        buf.clear();
        let style = ProgressStyle::with_template("{wide_msg:^}").unwrap();
        state.message = TabExpandedString::NoTabs(message.clone().into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], format!("{bold}{red}{reset}{green}{underline}{reset}{yellow}his {blue}is {magenta}a {cyan}m{white}{reset}").as_str());
    }

    #[test]
    fn multicolor_without_current_style() {
        set_colors_enabled(true);

        const CHARS: &str = "=-";
        const WIDTH: u16 = 8;
        let pos = Arc::new(AtomicPosition::new());
        // half finished
        pos.set(2);
        let state = ProgressState::new(Some(4), pos);
        let mut buf = Vec::new();

        let style = ProgressStyle::with_template("{wide_bar}")
            .unwrap()
            .progress_chars(CHARS);
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "====----");

        buf.clear();
        let style = ProgressStyle::with_template("{wide_bar:.red.on_blue/green.on_cyan}")
            .unwrap()
            .progress_chars(CHARS);
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(
            &buf[0],
            "\u{1b}[31m\u{1b}[44m====\u{1b}[0m\u{1b}[32m\u{1b}[46m----\u{1b}[0m"
        );
    }

    // #727: blink on the filled style must not carry into the empty segment.
    #[test]
    fn bar_style_does_not_bleed_attributes_into_empty() {
        set_colors_enabled(true);

        const CHARS: &str = "=>-";
        const WIDTH: u16 = 8;
        let pos = Arc::new(AtomicPosition::new());
        // half finished
        pos.set(2);
        let state = ProgressState::new(Some(4), pos);
        let mut buf = Vec::new();

        let style = ProgressStyle::with_template("{wide_bar:.blink.red/dim.white}")
            .unwrap()
            .progress_chars(CHARS);
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(
            &buf[0],
            "\u{1b}[31m\u{1b}[5m====>\u{1b}[0m\u{1b}[37m\u{1b}[2m---\u{1b}[0m"
        );
    }

    #[test]
    fn wide_element_style() {
        set_colors_enabled(true);

        const CHARS: &str = "=>-";
        const WIDTH: u16 = 8;
        let pos = Arc::new(AtomicPosition::new());
        // half finished
        pos.set(2);
        let mut state = ProgressState::new(Some(4), pos);
        let mut buf = Vec::new();

        let style = ProgressStyle::with_template("{wide_bar}")
            .unwrap()
            .progress_chars(CHARS);
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "====>---");

        buf.clear();
        let style = ProgressStyle::with_template("{wide_bar:.red.on_blue/green.on_cyan}")
            .unwrap()
            .progress_chars(CHARS);
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(
            &buf[0],
            "\u{1b}[31m\u{1b}[44m====>\u{1b}[0m\u{1b}[32m\u{1b}[46m---\u{1b}[0m"
        );

        buf.clear();
        let style = ProgressStyle::with_template("{wide_msg:^.red.on_blue}").unwrap();
        state.message = TabExpandedString::NoTabs("foobar".into());
        style.format_state(&state, &mut buf, WIDTH);
        assert_eq!(&buf[0], "\u{1b}[31m\u{1b}[44m foobar \u{1b}[0m");
    }

    #[test]
    fn multiline_handling() {
        const WIDTH: u16 = 80;
        let pos = Arc::new(AtomicPosition::new());
        let mut state = ProgressState::new(Some(10), pos);
        let mut buf = Vec::new();

        let mut style = ProgressStyle::default_bar();
        state.message = TabExpandedString::new("foo\nbar\nbaz".into(), 2);
        style.template = Template::from_str("{msg}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);

        assert_eq!(buf.len(), 3);
        assert_eq!(&buf[0], "foo");
        assert_eq!(&buf[1], "bar");
        assert_eq!(&buf[2], "baz");

        buf.clear();
        style.template = Template::from_str("{wide_msg}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);

        assert_eq!(buf.len(), 3);
        assert_eq!(&buf[0], "foo");
        assert_eq!(&buf[1], "bar");
        assert_eq!(&buf[2], "baz");

        buf.clear();
        state.prefix = TabExpandedString::new("prefix\nprefix".into(), 2);
        style.template = Template::from_str("{prefix} {wide_msg}").unwrap();
        style.format_state(&state, &mut buf, WIDTH);

        assert_eq!(buf.len(), 4);
        assert_eq!(&buf[0], "prefix");
        assert_eq!(&buf[1], "prefix foo");
        assert_eq!(&buf[2], "bar");
        assert_eq!(&buf[3], "baz");
    }

    #[cfg(feature = "unicode-width")]
    #[test]
    fn width_char() {
        let width = Width::new();
        assert_eq!(width.char('A'), 1);
        assert_eq!(width.char('█'), 1);
        assert_eq!(width.char('あ'), 2);
        assert_eq!(width.char('\r'), 0);

        width.is_cjk.store(true, Ordering::Relaxed);
        assert_eq!(width.char('A'), 1);
        assert_eq!(width.char('█'), 2);
        assert_eq!(width.char('あ'), 2);
        assert_eq!(width.char('\r'), 0);
    }

    #[cfg(feature = "unicode-width")]
    #[test]
    fn width_str() {
        let width = Width::new();
        assert_eq!(width.str("A"), 1);
        assert_eq!(width.str("█"), 1);
        assert_eq!(width.str("あ"), 2);

        width.is_cjk.store(true, Ordering::Relaxed);
        assert_eq!(width.str("A"), 1);
        assert_eq!(width.str("█"), 2);
        assert_eq!(width.str("あ"), 2);
    }

    #[cfg(feature = "unicode-width")]
    #[test]
    fn width_ansi_str() {
        let width = Width::new();
        assert_eq!(width.ansi_str("A"), 1);
        assert_eq!(width.ansi_str("█"), 1);
        assert_eq!(width.ansi_str("あ"), 2);
        assert_eq!(width.ansi_str("\u{1b}[31m█\u{1b}[0m"), 1);

        width.is_cjk.store(true, Ordering::Relaxed);
        assert_eq!(width.ansi_str("A"), 1);
        assert_eq!(width.ansi_str("█"), 2);
        assert_eq!(width.ansi_str("あ"), 2);
        assert_eq!(width.ansi_str("\u{1b}[31m█\u{1b}[0m"), 2);
    }
}
