//! A canned transport for the client's tests: it answers with queued replies
//! and records every request, so no test touches the network.

use super::transport::{HttpRequest, Transport};
use super::{lock, Client};
use crate::wire::{Method, Response};
use crate::Error;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// What the canned transport was asked to send.
pub(super) struct Seen {
    pub(super) method: Method,
    pub(super) url: String,
    pub(super) headers: Vec<(&'static str, String)>,
    pub(super) body: Option<String>,
    pub(super) max_body: usize,
}

impl Seen {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Answers with queued replies and records every request; panics when a
/// request arrives with no reply queued, so an unexpected call fails loudly.
#[derive(Default)]
pub(super) struct Canned {
    replies: Mutex<VecDeque<Result<Response, Error>>>,
    pub(super) seen: Mutex<Vec<Seen>>,
}

impl Transport for Arc<Canned> {
    fn send(&self, request: &HttpRequest<'_>) -> Result<Response, Error> {
        // The shared client writes the token as this header; record it
        // where the tests look for it.
        let mut headers = request.headers.clone();
        if let Some(token) = request.token {
            headers.push(("authorization", format!("Bearer {token}")));
        }
        lock(&self.seen).push(Seen {
            method: request.method,
            url: request.url.to_owned(),
            headers,
            body: request.body.map(str::to_owned),
            max_body: request.max_body,
        });
        lock(&self.replies)
            .pop_front()
            .expect("the client sent a request no reply was queued for")
    }
}

pub(super) fn reply(status: u16, headers: &[(&str, &str)], body: &str) -> Result<Response, Error> {
    Ok(Response {
        status,
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        body: body.as_bytes().to_vec(),
    })
}

/// A client whose transport gives `replies` in order.
pub(super) fn client(replies: Vec<Result<Response, Error>>) -> (Client, Arc<Canned>) {
    let canned = Arc::new(Canned::default());
    lock(&canned.replies).extend(replies);
    (Client::with_transport(Box::new(canned.clone())), canned)
}
