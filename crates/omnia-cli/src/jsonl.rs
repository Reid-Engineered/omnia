//! `omnia serve`: a JSON-lines session on stdin and stdout (mcp-plan.md sections 9.1 and 14).
//!
//! One session per stream (section 11.1): documents, idempotency keys and approvals live until
//! the input ends. Each non-blank input line is one request envelope, optionally with an `"id"`
//! (a string or an integer) that the response line echoes as its first field. Without an `id`
//! the response line is exactly the bytes `omnia call` prints for the same request (AD1).
//!
//! A line is decoded in the order of `Request::from_slice`: AK2 on the raw line, strict
//! parsing (duplicate keys and number spelling are refused, so the `id` is lifted from a value
//! that still had them checked), then the envelope decoder on the rest. A line that cannot be
//! parsed, or whose `id` is neither a string nor an integer, is answered without an `id`. A
//! blank line is skipped. A bad line never ends the session.

use std::{
    io::{self, BufRead, ErrorKind as IoErrorKind, Write},
    sync::mpsc,
    thread,
};

use omnia_agent::{
    AgentError, AgentService, ErrorKind, Form, MAX_REQUEST_BYTES, Request, Response, SessionId,
    error::Limit, schema::parse_envelope,
};
use serde_json::Value;

use crate::bridge::BridgeClient;

/// One frame of input: a line without its terminator, or the whole input for `omnia call -`.
///
/// At most `MAX_REQUEST_BYTES + 1` bytes are kept, so an oversized frame never sits in memory
/// whole; `len` is the frame's full length, which an AK2 refusal reports.
pub(crate) struct Frame {
    bytes: Vec<u8>,
    len: u64,
    /// Whether the frame's last byte is a carriage return.
    last_cr: bool,
    /// Whether the frame ended at its delimiter, which was consumed; false at the end of input.
    terminated: bool,
}

impl Frame {
    /// The frame's bytes; complete unless [`Self::oversized`].
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Whether the frame is over AK2 and so was not kept whole.
    pub(crate) fn oversized(&self) -> bool {
        self.len > MAX_REQUEST_BYTES
    }

    /// The AK2 refusal for this frame, the error `Request::from_slice` gives for the same
    /// bytes.
    pub(crate) fn limit_error(&self) -> AgentError {
        AgentError::new(ErrorKind::LimitExceeded {
            limit: Limit::RequestBytes,
            value: self.len,
        })
    }

    /// Drops the carriage return of a consumed `\r\n` line end, so it reads like `\n`. A
    /// carriage return at the end of the input, with no `\n` after it, is part of the line, as
    /// it is of the input to `omnia call -` (AD1, AK2).
    fn without_cr(mut self) -> Self {
        if self.last_cr && self.terminated {
            self.last_cr = false;
            self.len -= 1;
            // Kept whole, the frame still holds the carriage return; cut short, it never did.
            if let Ok(len) = usize::try_from(self.len)
                && self.bytes.len() > len
            {
                self.bytes.truncate(len);
            }
        }
        self
    }
}

/// Bytes kept of a frame: one past AK2, so a frame of exactly AK2 bytes plus a carriage
/// return is still kept whole.
const KEEP: u64 = MAX_REQUEST_BYTES + 1;

/// Reads one frame: up to `delim` (consumed, not included) or to the end of the input.
/// `None` at the end of the input when nothing was read.
pub(crate) fn read_frame(reader: &mut dyn BufRead, delim: Option<u8>) -> io::Result<Option<Frame>> {
    let mut frame = Frame {
        bytes: Vec::new(),
        len: 0,
        last_cr: false,
        terminated: false,
    };
    let mut any = false;
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == IoErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            return Ok(any.then_some(frame));
        }
        any = true;
        let end = delim.and_then(|d| buf.iter().position(|&b| b == d));
        let chunk = &buf[..end.unwrap_or(buf.len())];
        let room = usize::try_from(KEEP.saturating_sub(frame.bytes.len() as u64))
            .unwrap_or(usize::MAX)
            .min(chunk.len());
        frame.bytes.extend_from_slice(&chunk[..room]);
        if let Some(&last) = chunk.last() {
            frame.last_cr = last == b'\r';
        }
        frame.len = frame.len.saturating_add(chunk.len() as u64);
        let consumed = end.map_or(buf.len(), |i| i + 1);
        reader.consume(consumed);
        if end.is_some() {
            frame.terminated = true;
            return Ok(Some(frame));
        }
    }
}

/// A failure that belongs to no document: a request that did not decode.
pub(crate) fn refusal(error: AgentError) -> Response {
    Response::new(None, None, Err(error)).expect("an error response needs no document")
}

/// Serves `input` line by line on one new session of `service`, writing one response line per
/// request to `out` and flushing after each. Returns at the end of the input; the session is
/// closed either way.
pub(crate) fn serve(
    service: &mut AgentService,
    input: impl BufRead + Send + 'static,
    out: &mut dyn Write,
) -> io::Result<()> {
    let session = service.open_session();
    let result = serve_session(service, session, input, out);
    service.close_session(session);
    result
}

fn serve_session(
    service: &mut AgentService,
    session: SessionId,
    mut input: impl BufRead + Send + 'static,
    out: &mut dyn Write,
) -> io::Result<()> {
    let (sender, receiver) = mpsc::sync_channel(1);
    // As in MCP, a blocked stdin reader must not stop stdout-error shutdown.
    thread::Builder::new()
        .name("jsonl-stdin".into())
        .spawn(move || {
            loop {
                match read_frame(&mut input, Some(b'\n')) {
                    Ok(None) => break,
                    frame => {
                        let failed = frame.is_err();
                        if sender.send(frame.map(|f| f.expect("not EOF"))).is_err() || failed {
                            break;
                        }
                    }
                }
            }
        })?;
    loop {
        let frame = match receiver.try_recv() {
            Ok(frame) => frame?,
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            Err(mpsc::TryRecvError::Empty) => {
                if advance_job(service, session) {
                    continue;
                }
                match receiver.recv() {
                    Ok(frame) => frame?,
                    Err(_) => return Ok(()),
                }
            }
        };
        let frame = frame.without_cr();
        if !frame.oversized() && frame.bytes().iter().all(|b| is_json_space(*b)) {
            continue;
        }
        let line = answer(service, session, &frame);
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
        out.flush()?;
        advance_job(service, session);
    }
}

fn advance_job(service: &mut AgentService, session: SessionId) -> bool {
    let cancel = omnia_agent::CancelToken::new();
    service
        .poll_job(
            session,
            &mut omnia_agent::CallContext::new(&cancel, &mut ()),
        )
        .is_some()
}

/// JSON's insignificant whitespace (RFC 8259 section 2).
fn is_json_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// Serves `input` line by line over an attached app-mode [`BridgeClient`], writing one response
/// line per request to `out` and flushing after each.
pub(crate) fn serve_attached(
    bridge: &BridgeClient,
    mut input: impl BufRead + Send + 'static,
    out: &mut dyn Write,
) -> io::Result<()> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("jsonl-stdin".into())
        .spawn(move || {
            loop {
                match read_frame(&mut input, Some(b'\n')) {
                    Ok(None) => break,
                    frame => {
                        let failed = frame.is_err();
                        if sender.send(frame.map(|f| f.expect("not EOF"))).is_err() || failed {
                            break;
                        }
                    }
                }
            }
        })?;
    loop {
        let frame = match receiver.recv() {
            Ok(frame) => frame?,
            Err(_) => return Ok(()),
        };
        let frame = frame.without_cr();
        if !frame.oversized() && frame.bytes().iter().all(|b| is_json_space(*b)) {
            continue;
        }
        let line = answer_with(&frame, |request| bridge.request(Form::Envelope, request))?;
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
}

/// The response line for one input line.
pub(crate) fn answer(service: &mut AgentService, session: SessionId, frame: &Frame) -> String {
    answer_with(frame, |request| Ok(service.handle(session, request)))
        .expect("in-process service never fails I/O")
}

fn answer_with(
    frame: &Frame,
    dispatch: impl FnOnce(&Request) -> io::Result<Response>,
) -> io::Result<String> {
    if frame.oversized() {
        return Ok(refusal(frame.limit_error()).to_json());
    }
    let value = match parse_envelope(frame.bytes()) {
        Ok(value) => value,
        Err(error) => return Ok(refusal(error).to_json()),
    };
    let (id, envelope) = match lift_id(value) {
        Ok(parts) => parts,
        Err(error) => return Ok(refusal(error).to_json()),
    };
    let response = match Request::from_envelope_value(envelope) {
        Ok(request) => dispatch(&request)?,
        Err(error) => refusal(error),
    };
    Ok(echo(id.as_ref(), &response.to_json()))
}

/// Takes the JSON-lines `id` off an envelope parsed by `parse_strict`. Anything that is not an
/// object is left for the envelope decoder to refuse.
fn lift_id(value: Value) -> Result<(Option<Value>, Value), AgentError> {
    let Value::Object(mut map) = value else {
        return Ok((None, value));
    };
    let id = match map.remove("id") {
        None => None,
        Some(id @ Value::String(_)) => Some(id),
        Some(id @ Value::Number(_)) if id.is_i64() || id.is_u64() => Some(id),
        Some(_) => {
            return Err(AgentError::with_message(
                ErrorKind::SchemaViolation {
                    path: "/id".to_owned(),
                },
                "expected string or integer",
            ));
        }
    };
    Ok((id, Value::Object(map)))
}

/// The response line: `response` itself, or with `"id"` as its first field.
fn echo(id: Option<&Value>, response: &str) -> String {
    match id {
        None => response.to_owned(),
        Some(id) => {
            let rest = response
                .strip_prefix('{')
                .expect("a response is a JSON object");
            let id = serde_json::to_string(id).expect("ids serialize");
            format!("{{\"id\":{id},{rest}")
        }
    }
}

#[cfg(test)]
mod job_tests {
    use super::*;
    use omnia_agent::{
        CallContext, JobOutcome, StepJob, StepOutcome,
        schema::{JobId, JobPhase},
    };
    use std::{io::Read, time::Duration};

    struct WakeInput(mpsc::Sender<()>);
    impl StepJob for WakeInput {
        fn step(&mut self, _: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
            self.0.send(()).unwrap();
            Ok(StepOutcome::Finish(JobOutcome::ReadOnly))
        }
    }

    struct GatedInput {
        gate: Option<mpsc::Receiver<()>>,
        bytes: io::Cursor<Vec<u8>>,
    }
    impl Read for GatedInput {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if let Some(gate) = self.gate.take() {
                gate.recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)?;
            }
            self.bytes.read(out)
        }
    }

    /// A3.3/D8: idle stdin cannot prevent an already queued job from advancing.
    #[test]
    fn a3_3_jsonl_advances_jobs_while_stdin_is_blocked() {
        let mut service = AgentService::headless();
        let session = service.open_session();
        let (sender, receiver) = mpsc::channel();
        service
            .jobs_mut(session)
            .unwrap()
            .enqueue(Box::new(WakeInput(sender)), None)
            .unwrap();
        let input = io::BufReader::new(GatedInput {
            gate: Some(receiver),
            bytes: io::Cursor::new(
                b"{\"op\":\"job_status\",\"params\":{\"job_id\":\"j1\"}}\n".to_vec(),
            ),
        });
        let mut output = Vec::new();
        serve_session(&mut service, session, input, &mut output).unwrap();
        assert_eq!(
            service.job_status(session, JobId(1)).unwrap().state,
            JobPhase::Succeeded
        );
        let line: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(line["result"]["state"], "succeeded");
        service.close_session(session);
    }
}
