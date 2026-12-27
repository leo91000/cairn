//! No manager state is linked into the script: only framed JSON host calls.
mod isolation;

use super::{Completed, Frame, MAX_FRAME, MODEL_RESULT_LIMIT};
use rquickjs::{Context, Function, Promise, Runtime};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::{
    io::{BufRead, Read, Write},
    time::{Duration, Instant},
};

fn present_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(deserializer).map(Some)
}

// The manager writes the tag before the value. Serde can decode this
// adjacent tag directly into Value without also buffering the entire page
// as it does for the internally tagged Frame enum.
#[derive(Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum HostReply {
    Reply(Value),
}

fn read(reader: &mut impl BufRead) -> Result<Frame, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| "Code input interrupted.")?;
    // The extra byte allowed by take is reserved for the delimiter.
    if bytes.pop() != Some(b'\n') {
        return Err("Invalid code input.".into());
    }

    let frame = if bytes.starts_with(br#"{"type":"reply","#) {
        serde_json::from_slice(&bytes).map(|HostReply::Reply(value)| Frame::Reply { value })
    } else {
        serde_json::from_slice(&bytes)
    };
    frame.map_err(|_| "Invalid code frame.".into())
}

fn write(frame: &Frame) -> Result<(), String> {
    let bytes = serde_json::to_vec(frame).map_err(|_| "Invalid code output.")?;
    if bytes.len() > MAX_FRAME {
        return Err("Code output is too large.".into());
    }
    let mut output = std::io::stdout().lock();
    output
        .write_all(&bytes)
        .and_then(|()| output.write_all(b"\n"))
        .and_then(|()| output.flush())
        .map_err(|_| "Code output interrupted.".into())
}

fn host(name: String, args: &str) -> String {
    let call = || -> Result<Value, String> {
        let args = serde_json::from_str(args).map_err(|_| "Invalid operation arguments.")?;
        write(&Frame::Call { name, args })?;
        match read(&mut std::io::stdin().lock())? {
            Frame::Reply { value } => {
                // Move the page into the envelope. json! would copy it.
                let mut reply = json!({ "ok": true });
                reply["value"] = value;
                Ok(reply)
            }
            Frame::Denied { message, status } => {
                Ok(json!({ "ok": false, "message": message, "status": status }))
            }
            _ => Err("Invalid host response.".into()),
        }
    };
    call()
        .unwrap_or_else(|message| json!({ "ok": false, "message": message, "status": 502 }))
        .to_string()
}

fn evaluate(code: &str, input: &Value, names: &[String]) -> Result<Completed, String> {
    let runtime = Runtime::new().map_err(|_| "Cannot create code runtime.")?;
    runtime.set_memory_limit(64 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + Duration::from_secs(30);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let context = Context::full(&runtime).map_err(|_| "Cannot create code context.")?;

    context.with(|ctx| {
        // Borrow the serialized value while validating the complete document.
        // Oversized successful values do not need a second parsed allocation or
        // an oversized IPC frame, and their effects must never be repeated.
        #[derive(Deserialize)]
        struct Envelope<'a> {
            ok: bool,
            #[serde(borrow, default, deserialize_with = "present_value")]
            value: Option<&'a RawValue>,
            message: Option<String>,
        }

        let bridge = Function::new(ctx.clone(), |name: String, args: String| host(name, &args))
            .map_err(|_| "Cannot create code bridge.")?;
        ctx.globals()
            .set("__cairnHost", bridge)
            .map_err(|_| "Cannot expose code bridge.")?;
        ctx.globals()
            .set("__cairnInput", input.to_string())
            .map_err(|_| "Cannot expose code input.")?;

        let names = serde_json::to_string(names).map_err(|_| "Invalid operation names.")?;
        let prelude = format!(r#"
            (() => {{
                const host = globalThis.__cairnHost;
                delete globalThis.__cairnHost;
                Object.defineProperty(globalThis, "input", {{value: JSON.parse(globalThis.__cairnInput)}});
                delete globalThis.__cairnInput;
                const call = async (name, args = {{}}) => {{
                    const reply = JSON.parse(host(name, JSON.stringify(args)));
                    if (!reply.ok) {{
                        const error = new Error(reply.message);
                        error.status = reply.status;
                        throw error;
                    }}
                    return reply.value;
                }};
                const api = Object.create(null);
                api.call = call;
                for (const name of {names}) api[name] = (args) => call(name, args);
                Object.defineProperty(globalThis, "cairn", {{value: Object.freeze(api)}});
            }})();
        "#);
        ctx.eval::<(), _>(prelude)
            .map_err(|_| "Cannot initialize code bridge.")?;
        isolation::install()?;

        let source = format!(r#"
            (async () => {{
                try {{
                    const value = await (async () => {{
                        {code}
                    }})();
                    return JSON.stringify({{ok: true, value: value ?? null}});
                }} catch (error) {{
                    return JSON.stringify({{ok: false, message: String(error && error.message || error)}});
                }}
            }})()
        "#);
        let promise: Promise = ctx.eval(source)
            .map_err(|_| "Invalid JavaScript async function body.")?;
        let output: String = promise.finish()
            .map_err(|_| "JavaScript execution failed or exceeded its limits.")?;

        let envelope: Envelope<'_> = serde_json::from_str(&output)
            .map_err(|_| "Code must return a JSON value.")?;
        if !envelope.ok {
            let message = envelope.message.as_deref()
                .unwrap_or("JavaScript execution failed.");
            return Err(message.chars().take(4096).collect());
        }

        let value = envelope.value.ok_or("Code must return a JSON value.")?;
        if value.get().len() > MODEL_RESULT_LIMIT {
            return Ok(Completed::Truncated {
                value_bytes: value.get().len(),
            });
        }
        serde_json::from_str(value.get())
            .map(Completed::Value)
            .map_err(|_| "Code must return a JSON value.".into())
    })
}

/// Private Cairn subcommand. Source, operation names and JSON replies are the only inputs.
pub fn run() -> Result<(), String> {
    isolation::resources()?;
    let Frame::Start { code, input, names } = read(&mut std::io::stdin().lock())? else {
        return Err("Missing code request.".into());
    };
    let frame = match evaluate(&code, &input, &names) {
        Ok(Completed::Value(value)) => Frame::Done { value },
        Ok(Completed::Truncated { value_bytes }) => Frame::Truncated { value_bytes },
        Err(message) => Frame::Failure { message },
    };
    write(&frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_frame_limit_excludes_the_line_delimiter() {
        let mut bytes = br#"{"type":"reply","value":42}"#.to_vec();
        bytes.resize(MAX_FRAME, b' ');
        bytes.push(b'\n');
        assert!(matches!(read(&mut bytes.as_slice()), Ok(Frame::Reply { value }) if value == 42));

        bytes[MAX_FRAME] = b' ';
        bytes.push(b'\n');
        assert!(read(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn manager_replies_use_the_direct_decoder_and_preserve_json_values() {
        for value in [
            Value::Null,
            json!({
                "type": "denied",
                "value": [null, true, -1.5, u64::MAX, "quoted \"\n雪"],
                "status": 403,
            }),
            json!([{"id": 1}, {"id": 2}]),
        ] {
            let frame = Frame::Reply { value };
            let mut bytes = serde_json::to_vec(&frame).unwrap();
            bytes.push(b'\n');

            assert!(bytes.starts_with(br#"{"type":"reply","#));
            let decoded = read(&mut bytes.as_slice()).unwrap();
            assert_eq!(
                serde_json::to_vec(&decoded).unwrap(),
                &bytes[..bytes.len() - 1]
            );
        }
    }

    #[test]
    fn reply_decoding_keeps_frame_validation_and_nesting_limits() {
        for body in [
            r#"{"type":"reply","other":null}"#,
            r#"{"type":"reply","value":1,"extra":2}"#,
            r#"{"type":"reply","value":1,"value":2}"#,
            r#"{"type":"reply","type":"denied","value":1}"#,
            r#"{"type":"reply","value":1}{}"#,
            r#"{"type":"reply","value":1e999}"#,
        ] {
            let line = format!("{body}\n");
            assert!(serde_json::from_str::<Frame>(&line).is_err());
            assert_eq!(
                read(&mut line.as_bytes()).err().as_deref(),
                Some("Invalid code frame.")
            );
        }

        for depth in [126, 127, 128] {
            let value = format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
            let line = format!("{{\"type\":\"reply\",\"value\":{value}}}\n");
            assert_eq!(
                read(&mut line.as_bytes()).is_ok(),
                serde_json::from_str::<Frame>(&line).is_ok()
            );
        }
    }

    #[test]
    fn reordered_replies_and_denials_still_read_one_frame_at_a_time() {
        let mut lines = concat!(
            "{\"value\":42,\"type\":\"reply\"}\n",
            "{\"type\":\"denied\",\"status\":403,\"message\":\"refused\"}\n",
            "{\"type\":\"reply\",\"value\":null}"
        )
        .as_bytes();

        assert!(matches!(read(&mut lines), Ok(Frame::Reply { value }) if value == 42));
        assert!(matches!(
            read(&mut lines),
            Ok(Frame::Denied { status: 403, message }) if message == "refused"
        ));
        assert_eq!(
            read(&mut lines).err().as_deref(),
            Some("Invalid code input.")
        );
    }
}
