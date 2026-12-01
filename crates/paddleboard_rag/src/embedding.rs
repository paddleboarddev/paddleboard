//! HTTP client for the managed llama.cpp embedding server's `/v1/embeddings`
//! endpoint. Mirrors the request/parse pattern in `llama_cpp` (no dedicated
//! HTTP crate — just `http_client`).

use std::sync::Arc;

use anyhow::{Context as _, Result};
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient, Method, http};
use serde::{Deserialize, Serialize};

use paddleboard_llama_manager::DEFAULT_EMBEDDING_MODEL_ID;

// EmbeddingGemma 2 is trained with task-specific prompt prefixes; applying them
// for documents vs queries materially improves retrieval quality. These are the
// model card's "Code search" pair, which titles each document with its file
// name. Changing them changes every stored vector, so bump `INDEX_FORMAT` in
// paddleboard_rag.rs alongside.
const QUERY_PREFIX: &str = "task: code retrieval | query: ";

/// Number of texts sent per request — bounds request body size while cutting
/// round-trips versus embedding one text at a time.
const BATCH_SIZE: usize = 16;

#[derive(Clone, Copy)]
pub enum EmbedKind<'a> {
    /// A chunk of the file at this project-relative path.
    Document { path: &'a str },
    Query,
}

impl EmbedKind<'_> {
    fn apply(self, text: &str) -> String {
        match self {
            EmbedKind::Document { path } => format!("title: {path} | text: {text}"),
            EmbedKind::Query => format!("{QUERY_PREFIX}{text}"),
        }
    }
}

pub struct EmbeddingClient {
    http_client: Arc<dyn HttpClient>,
    base_url: String,
}

#[derive(Serialize)]
struct EmbeddingRequest {
    model: &'static str,
    input: Vec<String>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(Deserialize)]
struct EmbeddingData {
    embedding: Vec<f32>,
}

impl EmbeddingClient {
    pub fn new(http_client: Arc<dyn HttpClient>, port: u16) -> Self {
        Self {
            http_client,
            base_url: format!("http://127.0.0.1:{port}"),
        }
    }

    /// Embed `texts`, preserving order. Batches internally.
    pub async fn embed(&self, kind: EmbedKind<'_>, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut embeddings = Vec::with_capacity(texts.len());
        for batch in texts.chunks(BATCH_SIZE) {
            embeddings.extend(self.embed_batch(kind, batch).await?);
        }
        Ok(embeddings)
    }

    async fn embed_batch(&self, kind: EmbedKind<'_>, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let request_body = serde_json::to_string(&EmbeddingRequest {
            model: DEFAULT_EMBEDDING_MODEL_ID,
            input: texts.iter().map(|text| kind.apply(text)).collect(),
        })?;
        let request = http::Request::builder()
            .method(Method::POST)
            .uri(format!("{}/v1/embeddings", self.base_url))
            .header("Content-Type", "application/json")
            .body(AsyncBody::from(request_body))?;

        let mut response = self.http_client.send(request).await?;
        let mut response_body = String::new();
        response.body_mut().read_to_string(&mut response_body).await?;
        anyhow::ensure!(
            response.status().is_success(),
            "embedding request failed: {} {}",
            response.status(),
            response_body
        );

        let parsed: EmbeddingResponse = serde_json::from_str(&response_body)
            .context("failed to parse /v1/embeddings response")?;
        anyhow::ensure!(
            parsed.data.len() == texts.len(),
            "embedding server returned {} vectors for {} inputs",
            parsed.data.len(),
            texts.len()
        );
        Ok(parsed.data.into_iter().map(|item| item.embedding).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_titled_with_their_path_and_queries_with_the_task() {
        assert_eq!(
            EmbedKind::Document { path: "src/main.rs" }.apply("fn main() {}"),
            "title: src/main.rs | text: fn main() {}"
        );
        assert_eq!(
            EmbedKind::Query.apply("where is main"),
            "task: code retrieval | query: where is main"
        );
    }

    #[test]
    fn request_serializes_openai_shape() {
        let json = serde_json::to_string(&EmbeddingRequest {
            model: DEFAULT_EMBEDDING_MODEL_ID,
            input: vec!["a".into(), "b".into()],
        })
        .unwrap();
        assert!(json.contains(r#""model":"embeddinggemma-2""#));
        assert!(json.contains(r#""input":["a","b"]"#));
    }

    #[test]
    fn response_parses_float_arrays() {
        let response: EmbeddingResponse =
            serde_json::from_str(r#"{"data":[{"embedding":[0.1,0.2]},{"embedding":[0.3,0.4]}]}"#)
                .unwrap();
        assert_eq!(response.data.len(), 2);
        assert_eq!(response.data[0].embedding, vec![0.1, 0.2]);
    }
}
