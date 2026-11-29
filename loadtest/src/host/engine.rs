use anyhow::{Result, ensure};
use reqwest::{Client, Response, redirect::Policy};
use serde_json::Value;
use std::{path::Path, time::Duration};
use tokio::time::timeout;

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_EVENT_LINE: usize = 1024 * 1024;

pub(super) fn client(socket: &Path) -> Result<Client> {
    Ok(Client::builder()
        .unix_socket(socket)
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(REQUEST_TIMEOUT)
        .build()?)
}

pub(super) async fn get(client: &Client, path: &str) -> Result<Value> {
    timeout(REQUEST_TIMEOUT, async {
        Ok(request(client, path).await?.json().await?)
    })
    .await?
}

async fn request(client: &Client, path: &str) -> Result<Response> {
    let response = client.get(format!("http://docker{path}")).send().await?;
    ensure!(response.status().is_success());
    Ok(response)
}

pub(super) struct EventStream {
    response: Response,
    pending: Vec<u8>,
    offset: usize,
}

impl EventStream {
    pub(super) async fn open(client: &Client, query: &str) -> Result<Self> {
        let response = timeout(
            REQUEST_TIMEOUT,
            request(client, &format!("/events?{query}")),
        )
        .await??;
        Ok(Self {
            response,
            pending: Vec::new(),
            offset: 0,
        })
    }

    pub(super) async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            if let Some(end) = self.pending[self.offset..]
                .iter()
                .position(|byte| *byte == b'\n')
            {
                ensure!(end <= MAX_EVENT_LINE);
                let end = self.offset + end;
                let line = self.pending[self.offset..end].to_vec();
                self.offset = end + 1;
                return Ok(Some(line));
            }
            if self.offset > 0 {
                self.pending.drain(..self.offset);
                self.offset = 0;
            }
            ensure!(self.pending.len() <= MAX_EVENT_LINE);
            match self.response.chunk().await? {
                Some(chunk) => self.pending.extend_from_slice(&chunk),
                None if self.pending.is_empty() => return Ok(None),
                None => return Ok(Some(std::mem::take(&mut self.pending))),
            }
        }
    }
}
