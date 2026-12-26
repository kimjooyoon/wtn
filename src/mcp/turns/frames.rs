use super::*;

pub(in crate::mcp) struct Frames<R> {
    input: io::BufReader<R>,
    pub(super) line: Vec<u8>,
    large: bool,
    // What came after the request that ran and does not cancel it.
    held: Option<Option<Frame>>,
}

// A request, or the answer to a frame that holds none.
pub(super) type Frame = Result<Value, Value>;

impl Frames<io::StdinLock<'static>> {
    pub(in crate::mcp) fn stdin() -> Self {
        Self::of(io::stdin().lock())
    }

    /// Whether the message that came next takes back the request that ran.
    pub(in crate::mcp) fn is_cancelled(&mut self, id: &Value) -> Result<bool, String> {
        if !self.is_waiting() && !subscribe::has_input(0) {
            return Ok(false);
        }
        let next = self.next()?;
        if let Some(Ok(notice)) = &next
            && revision::cancelled(notice) == Some(id)
        {
            return Ok(true);
        }
        self.held = Some(next);
        Ok(false)
    }
}

impl<R: io::Read> Frames<R> {
    pub(super) fn of(input: R) -> Self {
        Self { input: io::BufReader::new(input), line: Vec::new(), large: false, held: None }
    }

    pub(in crate::mcp) fn is_waiting(&self) -> bool {
        !self.input.buffer().is_empty()
    }

    pub(in crate::mcp) fn next(&mut self) -> Result<Option<Frame>, String> {
        if let Some(held) = self.held.take() {
            return Ok(held);
        }
        let frame = self.read()?;
        self.recycle();
        Ok(frame)
    }

    // As `next`, and `line` has the bytes until `recycle`.
    pub(super) fn read(&mut self) -> Result<Option<Frame>, String> {
        let n = crate::read_frame(&mut self.input, &mut self.line, LIMIT).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(None);
        }
        if n > LIMIT {
            (self.line, self.large) = (Vec::new(), false);
            return Ok(Some(Err(error(&Value::Null, -32600, "MCP request exceeds 1 MiB"))));
        }
        Ok(Some(parse(&self.line)))
    }

    pub(super) fn recycle(&mut self) {
        recycle_input(&mut self.line, &mut self.large, LIMIT);
    }
}

pub(super) fn parse(line: &[u8]) -> Frame {
    serde_json::from_slice(line).map_err(|_| error(&Value::Null, -32700, "Parse error"))
}
