//! The desktop's end of a connection over in-memory pipes, for the tests
//! of the requests (MON-IMPL-36, MON-IMPL-37).

use std::io::{pipe, PipeWriter, Read, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use senvakara_monitor_core::protocol::{
    from_payload, Decoder, ErrorCode, ErrorReply, Frame, Hello, Kind, Request, VersionRange,
    WriteAuth,
};

use super::{serve_connection, Context, Outcome};

/// The per-host secret of the tests.
pub(crate) const SECRET: &str = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";

pub(crate) fn auth(secret: &str) -> WriteAuth {
    WriteAuth {
        secret: secret.to_string(),
    }
}

/// The desktop's end of one connection.
pub(crate) struct Desktop {
    to_agent: PipeWriter,
    frames: Receiver<Frame>,
    agent: JoinHandle<Outcome>,
}

impl Desktop {
    pub(crate) fn connect(ctx: Arc<Context>) -> Self {
        let (agent_reads, to_agent) = pipe().unwrap();
        let (mut from_agent, agent_writes) = pipe().unwrap();
        let agent = thread::spawn(move || serve_connection(agent_reads, agent_writes, ctx));
        let (sender, frames) = mpsc::channel();
        thread::spawn(move || {
            let mut decoder = Decoder::new();
            let mut buf = [0u8; 4096];
            while let Ok(read @ 1..) = from_agent.read(&mut buf) {
                decoder.push(&buf[..read]);
                while let Ok(Some(frame)) = decoder.next_frame() {
                    if sender.send(frame).is_err() {
                        return;
                    }
                }
            }
        });
        let mut desktop = Self {
            to_agent,
            frames,
            agent,
        };
        let hello = Hello {
            accepts: VersionRange::new(1, 1),
            client: "senvakara/test".into(),
        };
        desktop.send(&hello.to_frame());
        assert_eq!(desktop.next().kind, Kind::Welcome);
        desktop
    }

    pub(crate) fn send(&mut self, frame: &Frame) {
        self.to_agent.write_all(&frame.encode().unwrap()).unwrap();
    }

    pub(crate) fn next(&self) -> Frame {
        self.frames.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    pub(crate) fn ask(&mut self, id: u32, request: &Request) -> Frame {
        self.send(&request.to_frame(id));
        let frame = self.next();
        assert_eq!(frame.id, id);
        frame
    }

    pub(crate) fn call<T: serde::de::DeserializeOwned>(&mut self, id: u32, request: &Request) -> T {
        let frame = self.ask(id, request);
        assert_eq!(frame.kind, Kind::Response, "{frame:?}");
        from_payload(&frame.payload).unwrap()
    }

    pub(crate) fn refused(&mut self, id: u32, request: &Request) -> ErrorCode {
        let frame = self.ask(id, request);
        assert_eq!(frame.kind, Kind::Error, "{frame:?}");
        ErrorReply::decode(&frame.payload).unwrap().code
    }

    pub(crate) fn leave(self) {
        drop(self.to_agent);
        assert_eq!(self.agent.join().unwrap(), Outcome::Closed);
    }
}
