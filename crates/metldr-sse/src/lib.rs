//! What the provider clients share: the HTTP requests, the bounded event framing, and one
//! client and conversation over each provider's protocol.

mod client;

pub use client::{Client, Conversation, RESULT_MAX, Reply, Result, TIMEOUT_SECS, Wire};

type Framed<T> = std::result::Result<T, String>;

/// One turn of a conversation sent to a provider.
#[derive(Clone, Copy, Debug)]
pub struct Turn<'a> {
    pub assistant: bool,
    pub text: &'a str,
    /// Bytes at the start of `text` that a later request repeats, such as the page under a
    /// question; a provider that saves prompts on request saves up to here. 0 for none.
    pub shared: usize,
    /// Inline JPEGs, in base64, in the order the reader attached them.
    pub pictures: &'a [String],
}

impl<'a> Turn<'a> {
    pub fn user(text: &'a str) -> Self {
        Self { assistant: false, text, shared: 0, pictures: &[] }
    }

    /// The part a later request repeats, when there is one, and the rest.
    pub fn parts(&self) -> (Option<&'a str>, &'a str) {
        match self.text.split_at_checked(self.shared) {
            Some((shared, rest)) if !shared.is_empty() && !rest.is_empty() => (Some(shared), rest),
            _ => (None, self.text),
        }
    }
}

/// How far one response may grow before its client gives up on it.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    /// Bytes of reply text.
    pub text: usize,
    /// Bytes of one reasoning, signature or argument block.
    pub block: usize,
    pub events: usize,
    /// Bytes of the whole stream; providers spend 100 to 400 of them on one token.
    pub stream: usize,
    /// Tokens the model may write, its reasoning included.
    pub tokens: u32,
    /// Seconds the provider may stay silent.
    pub secs: u16,
    /// Whether text that stops at the token limit still is the reply.
    pub cut: bool,
}

impl Bounds {
    /// One browser step, or one short text.
    pub const STEP: Self = Self {
        text: 8_192,
        block: 65_536,
        events: 16_384,
        stream: 4_194_304,
        tokens: 8_192,
        secs: 45,
        cut: false,
    };
    /// One chat reply.
    pub const REPLY: Self = Self {
        text: 65_536,
        block: 262_144,
        events: 65_536,
        stream: 8_388_608,
        tokens: 16_384,
        secs: 300,
        cut: true,
    };
}

impl Default for Bounds {
    fn default() -> Self {
        Self::STEP
    }
}

#[cfg(test)]
mod checks;
pub mod http;

pub struct Sse {
    provider: &'static str,
    line: Vec<u8>,
    data: String,
    event: String,
    started: bool,
    after_cr: bool,
    bound: usize,
}

impl Sse {
    pub fn new(provider: &'static str) -> Self {
        Self::with_bound(provider, 131_072)
    }

    pub fn with_bound(provider: &'static str, bound: usize) -> Self {
        Self {
            provider,
            line: Vec::new(),
            data: String::new(),
            event: String::new(),
            started: false,
            after_cr: false,
            bound,
        }
    }

    /// Consumes `input` up to and including the line that completes the next event, and returns
    /// that event; returns `None` once `input` is used up. Line ends are found with a SIMD scan,
    /// and line bytes are copied in bulk.
    pub fn next(&mut self, input: &mut &[u8]) -> Framed<Option<(String, String)>> {
        while let Some((&first, rest)) = input.split_first() {
            if std::mem::take(&mut self.after_cr) && first == b'\n' {
                *input = rest;
                continue;
            }
            let Some(at) = memchr::memchr2(b'\r', b'\n', input) else {
                self.extend(input)?;
                *input = &[];
                break;
            };
            self.extend(&input[..at])?;
            self.after_cr = input[at] == b'\r';
            *input = &input[at + 1..];
            if let Some(frame) = self.line()? {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }

    fn extend(&mut self, bytes: &[u8]) -> Framed<()> {
        if self.line.len().saturating_add(bytes.len()) > self.bound {
            return Err(format!("{} SSE line exceeds bound", self.provider));
        }
        self.line.extend_from_slice(bytes);
        Ok(())
    }

    fn line(&mut self) -> Framed<Option<(String, String)>> {
        let line = std::str::from_utf8(&self.line)
            .map_err(|_| format!("{} SSE is not UTF8", self.provider))?;
        let line = if self.started {
            line
        } else {
            line.strip_prefix('\u{feff}').unwrap_or(line)
        };
        self.started = true;
        let frame = if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            if self.data.is_empty() {
                None
            } else {
                self.data.pop();
                Some((event, std::mem::take(&mut self.data)))
            }
        } else {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "data" => {
                    if self.data.len().saturating_add(value.len() + 1) > self.bound {
                        return Err(format!("{} SSE event exceeds bound", self.provider));
                    }
                    self.data.reserve(value.len() + 1);
                    self.data.push_str(value);
                    self.data.push('\n');
                }
                "event" => self.event = value.into(),
                _ => {}
            }
            None
        };
        self.line.clear();
        Ok(frame)
    }

    pub fn finish(self) -> Framed<()> {
        if self.line.is_empty() && self.data.is_empty() && self.event.is_empty() {
            Ok(())
        } else {
            Err(format!("{} SSE ended within an event", self.provider))
        }
    }
}
