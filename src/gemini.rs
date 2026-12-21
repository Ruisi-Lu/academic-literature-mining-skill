use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::time::sleep;
use tracing::warn;

use crate::config::Settings;

/// Asymmetric retrieval prefix that Gemini Embedding 2 expects on text-only queries. Multimodal
/// page documents are embedded without a task prefix.
const QUERY_TASK_PREFIX: &str = "task: search result | query: ";
const MAX_PAGE_IMAGE_BYTES: usize = 15 * 1024 * 1024;
/// Keeps one batchEmbedContents body safely below the 100 MB inline request limit after base64.
const MAX_EMBED_BATCH_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ATTEMPTS: u32 = 6;
const MAX_RETRY_DELAY_SECONDS: u64 = 60;
const RELEVANCE_QUESTION: &str = "relevance";
const SAFETY_BLOCK_CODES: [&str; 7] = [
    "safety",
    "prohibited_content",
    "blocklist",
    "image_safety",
    "content_blocked",
    "jailbreak",
    "model_armor",
];

/// Ordered, linear rubric for title-and-abstract screening. The Decisions API returns the
/// probability-weighted level index, so adjacent levels must stay clearly distinct.
const SCREENING_LEVELS: [&str; 4] = [
    "Not relevant: the paper does not address the research question, or an exclusion criterion clearly applies.",
    "Marginal: the paper shares the broad topic but addresses the research question only in passing.",
    "Relevant: the paper addresses the research question and is consistent with the inclusion criteria, but only partly or indirectly.",
    "Highly relevant: the paper directly addresses the research question, is consistent with the inclusion criteria, and no exclusion criterion applies.",
];

/// Ordered, linear rubric for page-level evidence reranking.
const PAGE_LEVELS: [&str; 4] = [
    "No evidence: the page contains nothing about the query.",
    "Tangential: the page mentions the topic but gives no usable evidence for the query.",
    "Supporting: the page contains information that partly answers or supports the query.",
    "Direct evidence: the page contains findings, data, methods, or statements that directly answer the query.",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RelevanceScore {
    /// Expected rubric level divided by the highest level index, in [0, 1].
    pub score: f64,
    /// Spread-aware certainty reported by Gemini Decision 2, in [0, 1].
    pub confidence: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RelevanceDecision {
    Scored(RelevanceScore),
    /// The provider refused to evaluate this input; retrying the same input cannot succeed.
    Blocked {
        code: String,
    },
}

#[derive(Clone, Debug)]
pub struct PageModelInput {
    pub image_path: PathBuf,
    pub text: String,
}

#[derive(Clone)]
pub struct GeminiClient {
    client: Client,
    settings: Settings,
}

impl GeminiClient {
    pub fn new(settings: &Settings) -> Result<Self> {
        settings.require_gemini()?;
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(settings.timeout_seconds.max(60)))
                .build()?,
            settings: settings.clone(),
        })
    }

    /// Makes one minimal live embedding and one decision to prove that the key, both pinned
    /// models, and the configured vector size work before a long run depends on them.
    pub async fn health(&self) -> Result<()> {
        let probe = "litmine doctor connectivity check";
        let vector = self.embed_query(probe).await?;
        if vector.len() != self.settings.vector_size {
            bail!(
                "{} returned {} dimensions, expected QDRANT_VECTOR_SIZE={}",
                self.settings.embed_model,
                vector.len(),
                self.settings.vector_size
            );
        }
        match self
            .score_records(probe, &[format!("Title: {probe}")])
            .await?
            .first()
        {
            Some(RelevanceDecision::Scored(_)) => Ok(()),
            other => bail!(
                "{} connectivity check returned no score: {other:?}",
                self.settings.decision_model
            ),
        }
    }

    pub async fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        let payload =
            query_embedding_request(&self.settings.embed_model, query, self.settings.vector_size);
        let response: EmbedContentResponse = self
            .post_expecting_success(&self.embedding_url("embedContent"), &payload)
            .await?;
        Ok(response.embedding.values)
    }

    pub async fn embed_pages(&self, pages: &[PageModelInput]) -> Result<Vec<Vec<f32>>> {
        if pages.is_empty() {
            return Ok(Vec::new());
        }
        let mut requests = Vec::with_capacity(pages.len());
        let mut image_bytes = 0;
        for page in pages {
            let image = PageImage::load(&page.image_path).await?;
            image_bytes += image.decoded_len;
            requests.push(page_embedding_request(
                &self.settings.embed_model,
                &page.text,
                &image,
                self.settings.vector_size,
            ));
        }
        if image_bytes > MAX_EMBED_BATCH_IMAGE_BYTES {
            bail!(
                "{} page images total {image_bytes} bytes, above the {MAX_EMBED_BATCH_IMAGE_BYTES}-byte batch budget; lower GEMINI_EMBED_BATCH_SIZE",
                pages.len()
            );
        }
        let response: BatchEmbedContentsResponse = self
            .post_expecting_success(
                &self.embedding_url("batchEmbedContents"),
                &json!({"requests": requests}),
            )
            .await?;
        if response.embeddings.len() != pages.len() {
            bail!(
                "Gemini returned {} embeddings for {} PDF pages",
                response.embeddings.len(),
                pages.len()
            );
        }
        Ok(response
            .embeddings
            .into_iter()
            .map(|embedding| embedding.values)
            .collect())
    }

    /// Scores title-and-abstract passages against the screening query, one isolated decision per
    /// record so a score never depends on which other records share the run.
    pub async fn score_records(
        &self,
        screening_query: &str,
        passages: &[String],
    ) -> Result<Vec<RelevanceDecision>> {
        let instructions = screening_instructions(screening_query);
        let instructions = instructions.as_str();
        stream::iter(passages.iter().map(|passage| async move {
            let payload = decision_request(
                &self.settings.decision_model,
                json!(passage),
                instructions,
                &SCREENING_LEVELS,
            );
            self.decide(&payload, SCREENING_LEVELS.len()).await
        }))
        .buffered(self.settings.decision_concurrency)
        .try_collect()
        .await
    }

    /// Reranks retrieved PDF pages using the same native-text-plus-image representation that was
    /// embedded.
    pub async fn score_pages(
        &self,
        query: &str,
        pages: &[PageModelInput],
    ) -> Result<Vec<RelevanceDecision>> {
        let instructions = page_instructions(query);
        let instructions = instructions.as_str();
        stream::iter(pages.iter().map(|page| async move {
            let image = PageImage::load(&page.image_path).await?;
            let payload = decision_request(
                &self.settings.decision_model,
                page_decision_input(&page.text, &image, &self.settings.decision_media_resolution),
                instructions,
                &PAGE_LEVELS,
            );
            self.decide(&payload, PAGE_LEVELS.len()).await
        }))
        .buffered(self.settings.decision_concurrency)
        .try_collect()
        .await
    }

    async fn decide(&self, payload: &Value, levels: usize) -> Result<RelevanceDecision> {
        let url = format!("{}/decisions", self.settings.gemini_api_base_url);
        match self.post(&url, payload).await? {
            ApiReply::Success(body) => {
                let response: DecisionResponse =
                    serde_json::from_str(&body).context("decode Gemini Decisions response")?;
                relevance_from_response(&response, levels).map(RelevanceDecision::Scored)
            }
            ApiReply::Rejected { status, body } => match safety_block_code(status, &body) {
                Some(code) => Ok(RelevanceDecision::Blocked { code }),
                None => bail!("Gemini Decisions request failed ({status}): {body}"),
            },
        }
    }

    fn embedding_url(&self, method: &str) -> String {
        format!(
            "{}/models/{}:{method}",
            self.settings.gemini_api_base_url, self.settings.embed_model
        )
    }

    async fn post_expecting_success<T>(&self, url: &str, payload: &Value) -> Result<T>
    where
        T: DeserializeOwned,
    {
        match self.post(url, payload).await? {
            ApiReply::Success(body) => {
                serde_json::from_str(&body).context("decode Gemini API response")
            }
            ApiReply::Rejected { status, body } => {
                bail!("Gemini API request failed ({status}): {body}")
            }
        }
    }

    /// Sends one request, retrying rate limits, server errors, and transport failures. The API key
    /// travels only in a header, so it can never leak through a URL in an error or log line.
    async fn post(&self, url: &str, payload: &Value) -> Result<ApiReply> {
        let mut backoff = 2;
        for attempt in 1..=MAX_ATTEMPTS {
            let response = self
                .client
                .post(url)
                .header("x-goog-api-key", &self.settings.gemini_api_key)
                .header("accept", "application/json")
                .json(payload)
                .send()
                .await;
            match response {
                Ok(response) if response.status().is_success() => {
                    return response
                        .text()
                        .await
                        .map(ApiReply::Success)
                        .context("read Gemini API response");
                }
                Ok(response) => {
                    let status = response.status();
                    let retry_after = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse::<u64>().ok());
                    let body = response.text().await.unwrap_or_default();
                    let retryable =
                        status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
                    if !retryable {
                        return Ok(ApiReply::Rejected { status, body });
                    }
                    if attempt == MAX_ATTEMPTS {
                        bail!(
                            "Gemini API request still failing after {MAX_ATTEMPTS} attempts ({status}): {body}"
                        );
                    }
                    let delay = retry_after
                        .or_else(|| retry_delay_hint(&body))
                        .unwrap_or(backoff)
                        .min(MAX_RETRY_DELAY_SECONDS);
                    warn!(attempt, %status, delay, "retrying Gemini API request");
                    sleep(Duration::from_secs(delay)).await;
                }
                Err(error) if attempt < MAX_ATTEMPTS => {
                    warn!(attempt, %error, "retrying Gemini API network failure");
                    sleep(Duration::from_secs(backoff)).await;
                }
                Err(error) => return Err(error).context("Gemini API request failed"),
            }
            backoff = (backoff * 2).min(MAX_RETRY_DELAY_SECONDS);
        }
        bail!("Gemini API request exhausted retries")
    }
}

enum ApiReply {
    Success(String),
    Rejected { status: StatusCode, body: String },
}

struct PageImage {
    mime_type: &'static str,
    base64: String,
    decoded_len: usize,
}

impl PageImage {
    async fn load(path: &Path) -> Result<Self> {
        let mime_type = page_image_mime_type(path)?;
        let bytes = tokio::fs::read(path)
            .await
            .with_context(|| format!("read page image {}", path.display()))?;
        if bytes.len() > MAX_PAGE_IMAGE_BYTES {
            bail!(
                "page image exceeds the {MAX_PAGE_IMAGE_BYTES}-byte inline limit: {}",
                path.display()
            );
        }
        Ok(Self {
            mime_type,
            base64: STANDARD.encode(&bytes),
            decoded_len: bytes.len(),
        })
    }
}

/// Gemini Embedding 2 accepts only PNG and JPEG images.
fn page_image_mime_type(path: &Path) -> Result<&'static str> {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => Ok("image/jpeg"),
        "png" => Ok("image/png"),
        _ => bail!(
            "unsupported page image format (expected .jpg, .jpeg, or .png): {}",
            path.display()
        ),
    }
}

fn query_embedding_request(model: &str, query: &str, dimensions: usize) -> Value {
    json!({
        "model": format!("models/{model}"),
        "content": {"parts": [{"text": format!("{QUERY_TASK_PREFIX}{}", query.trim())}]},
        "outputDimensionality": dimensions
    })
}

/// Builds one aggregated text-plus-image page embedding. The image goes first because inputs past
/// the 8,192-token limit are silently truncated: an unusually long text layer then loses its tail
/// instead of dropping the complete rendered page.
fn page_embedding_request(model: &str, text: &str, image: &PageImage, dimensions: usize) -> Value {
    let mut parts = vec![json!({
        "inlineData": {"mimeType": image.mime_type, "data": image.base64}
    })];
    let text = text.trim();
    if !text.is_empty() {
        parts.push(json!({"text": text}));
    }
    json!({
        "model": format!("models/{model}"),
        "content": {"parts": parts},
        "outputDimensionality": dimensions
    })
}

fn screening_instructions(screening_query: &str) -> String {
    format!(
        "Rate how relevant the paper described in the input is to this literature review.\n\nResearch question and screening criteria:\n{}",
        screening_query.trim()
    )
}

fn page_instructions(query: &str) -> String {
    format!(
        "Rate how useful the PDF page in the input is as evidence for this query.\n\nQuery: {}",
        query.trim()
    )
}

fn page_decision_input(text: &str, image: &PageImage, resolution: &str) -> Value {
    let mut blocks = Vec::with_capacity(2);
    let text = text.trim();
    if !text.is_empty() {
        // Adjacent text blocks are concatenated without a separator, so end with a newline.
        blocks.push(json!({"type": "text", "text": format!("{text}\n")}));
    }
    blocks.push(json!({
        "type": "image",
        "data": image.base64,
        "mime_type": image.mime_type,
        "resolution": resolution
    }));
    Value::Array(blocks)
}

/// Untrusted document content stays in `input`; the trusted query and rubric go in the question.
fn decision_request(model: &str, input: Value, instructions: &str, levels: &[&str]) -> Value {
    json!({
        "model": model,
        "input": input,
        "questions": {
            RELEVANCE_QUESTION: {
                "type": "score",
                "instructions": instructions,
                "criteria": levels
            }
        }
    })
}

fn relevance_from_response(response: &DecisionResponse, levels: usize) -> Result<RelevanceScore> {
    let answer = response
        .answers
        .get(RELEVANCE_QUESTION)
        .context("Gemini Decisions response omitted the relevance answer")?;
    if answer.kind != "score" {
        bail!(
            "Gemini Decisions returned a {} answer for a score question",
            answer.kind
        );
    }
    let score = answer
        .score
        .filter(|value| value.is_finite())
        .context("Gemini Decisions score answer has no finite score")?;
    let highest_level = levels.saturating_sub(1).max(1) as f64;
    Ok(RelevanceScore {
        score: (score / highest_level).clamp(0.0, 1.0),
        confidence: answer
            .confidence
            .filter(|value| value.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 1.0),
    })
}

/// Input safety filters answer HTTP 400 with a string `error.code`; ordinary validation errors
/// carry a numeric code and must stay hard failures.
fn safety_block_code(status: StatusCode, body: &str) -> Option<String> {
    if status != StatusCode::BAD_REQUEST {
        return None;
    }
    let value: Value = serde_json::from_str(body).ok()?;
    let code = value.get("error").unwrap_or(&value).get("code")?.as_str()?;
    SAFETY_BLOCK_CODES.contains(&code).then(|| code.to_owned())
}

/// Reads the `retryDelay` (for example "17s") that Google attaches to quota errors.
fn retry_delay_hint(body: &str) -> Option<u64> {
    let value: Value = serde_json::from_str(body).ok()?;
    value
        .pointer("/error/details")?
        .as_array()?
        .iter()
        .find_map(|detail| detail.get("retryDelay")?.as_str())
        .and_then(|delay| delay.trim_end_matches('s').parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| seconds.ceil() as u64)
}

#[derive(Debug, Deserialize)]
struct EmbedContentResponse {
    embedding: ContentEmbedding,
}

#[derive(Debug, Deserialize)]
struct BatchEmbedContentsResponse {
    embeddings: Vec<ContentEmbedding>,
}

#[derive(Debug, Deserialize)]
struct ContentEmbedding {
    values: Vec<f32>,
}

#[derive(Debug, Deserialize)]
struct DecisionResponse {
    answers: HashMap<String, DecisionAnswer>,
}

#[derive(Debug, Deserialize)]
struct DecisionAnswer {
    #[serde(rename = "type")]
    kind: String,
    score: Option<f64>,
    confidence: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    fn image() -> PageImage {
        PageImage {
            mime_type: "image/jpeg",
            base64: "aW1hZ2U=".to_owned(),
            decoded_len: 5,
        }
    }

    fn decision_response(body: &str) -> DecisionResponse {
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn query_embeddings_carry_the_retrieval_task_prefix_and_dimension() {
        let request = query_embedding_request("gemini-embedding-2", "  dose response  ", 3072);
        assert_eq!(request["model"], "models/gemini-embedding-2");
        assert_eq!(
            request["content"]["parts"][0]["text"],
            "task: search result | query: dose response"
        );
        assert_eq!(request["outputDimensionality"], 3072);
    }

    #[test]
    fn page_embeddings_aggregate_the_image_then_unprefixed_native_text() {
        let request =
            page_embedding_request("gemini-embedding-2", " Native PDF text ", &image(), 768);
        let parts = request["content"]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["inlineData"]["mimeType"], "image/jpeg");
        assert_eq!(parts[0]["inlineData"]["data"], "aW1hZ2U=");
        assert_eq!(parts[1]["text"], "Native PDF text");
        assert_eq!(request["outputDimensionality"], 768);
    }

    #[test]
    fn pages_without_native_text_fall_back_to_image_only_inputs() {
        let request = page_embedding_request("gemini-embedding-2", " \n\t ", &image(), 3072);
        assert_eq!(request["content"]["parts"].as_array().unwrap().len(), 1);

        let input = page_decision_input("", &image(), "medium");
        let blocks = input.as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "image");
    }

    #[test]
    fn page_decisions_send_text_and_image_blocks_with_the_configured_resolution() {
        let input = page_decision_input(" Native PDF text ", &image(), "low");
        assert_eq!(
            input,
            json!([
                {"type": "text", "text": "Native PDF text\n"},
                {"type": "image", "data": "aW1hZ2U=", "mime_type": "image/jpeg", "resolution": "low"}
            ])
        );
    }

    #[test]
    fn decisions_ask_one_score_question_with_the_query_outside_the_untrusted_input() {
        let request = decision_request(
            "gemini-decision-2",
            json!("Title: A paper"),
            &screening_instructions("Does X cause Y?\nExclude: editorials"),
            &SCREENING_LEVELS,
        );
        assert_eq!(request["model"], "gemini-decision-2");
        assert_eq!(request["input"], "Title: A paper");
        let question = &request["questions"]["relevance"];
        assert_eq!(question["type"], "score");
        assert_eq!(question["criteria"].as_array().unwrap().len(), 4);
        let instructions = question["instructions"].as_str().unwrap();
        assert!(instructions.contains("Does X cause Y?"));
        assert!(instructions.contains("Exclude: editorials"));
        assert!(page_instructions(" figure 3 ").ends_with("Query: figure 3"));
    }

    #[test]
    fn normalizes_the_expected_rubric_level_and_keeps_confidence() {
        let response = decision_response(
            r#"{"answers":{"relevance":{"type":"score","score":2.4,"probabilities":{"0":0.0,"1":0.1,"2":0.4,"3":0.5},"confidence":0.64}}}"#,
        );
        let relevance = relevance_from_response(&response, 4).unwrap();
        assert!((relevance.score - 0.8).abs() < 1e-12);
        assert_eq!(relevance.confidence, 0.64);
    }

    #[test]
    fn rejects_missing_or_mistyped_relevance_answers() {
        let missing = decision_response(r#"{"answers":{}}"#);
        assert!(
            relevance_from_response(&missing, 4)
                .unwrap_err()
                .to_string()
                .contains("omitted the relevance answer")
        );
        let mistyped = decision_response(
            r#"{"answers":{"relevance":{"type":"noul","noul":0.9,"confidence":0.9}}}"#,
        );
        assert!(relevance_from_response(&mistyped, 4).is_err());
    }

    #[test]
    fn only_string_safety_codes_on_http_400_count_as_blocked() {
        let blocked = r#"{"error":{"code":"image_safety","message":"blocked"}}"#;
        assert_eq!(
            safety_block_code(StatusCode::BAD_REQUEST, blocked).as_deref(),
            Some("image_safety")
        );
        assert_eq!(safety_block_code(StatusCode::FORBIDDEN, blocked), None);
        let validation = r#"{"error":{"code":400,"status":"INVALID_ARGUMENT","message":"bad"}}"#;
        assert_eq!(safety_block_code(StatusCode::BAD_REQUEST, validation), None);
        assert_eq!(safety_block_code(StatusCode::BAD_REQUEST, "not json"), None);
    }

    #[test]
    fn reads_quota_retry_delays_from_error_details() {
        let body = r#"{"error":{"code":429,"details":[{"@type":"type.googleapis.com/google.rpc.Help"},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"16.2s"}]}}"#;
        assert_eq!(retry_delay_hint(body), Some(17));
        assert_eq!(retry_delay_hint(r#"{"error":{"code":429}}"#), None);
    }

    #[test]
    fn accepts_only_image_formats_the_embedding_model_supports() {
        assert_eq!(
            page_image_mime_type(Path::new("p/00001.JPG")).unwrap(),
            "image/jpeg"
        );
        assert_eq!(
            page_image_mime_type(Path::new("p/1.png")).unwrap(),
            "image/png"
        );
        assert!(page_image_mime_type(Path::new("p/1.webp")).is_err());
    }

    struct Recorded {
        path: String,
        api_key: String,
        body: Value,
    }

    /// Serves the canned (status, extra headers, body) replies in order on a loopback port and
    /// records what the client sent.
    fn serve(replies: Vec<(u16, &'static str, String)>) -> (String, JoinHandle<Vec<Recorded>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}/v1beta", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut recorded = Vec::new();
            for (status, headers, reply) in replies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut content_length = 0;
                let mut api_key = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        match name.to_ascii_lowercase().as_str() {
                            "content-length" => content_length = value.trim().parse().unwrap(),
                            "x-goog-api-key" => api_key = value.trim().to_owned(),
                            _ => {}
                        }
                    }
                }
                let mut body = vec![0; content_length];
                reader.read_exact(&mut body).unwrap();
                recorded.push(Recorded {
                    path: request_line.split_whitespace().nth(1).unwrap().to_owned(),
                    api_key,
                    body: serde_json::from_slice(&body).unwrap(),
                });
                let response = format!(
                    "HTTP/1.1 {status} Canned\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{reply}",
                    reply.len()
                );
                reader.get_mut().write_all(response.as_bytes()).unwrap();
            }
            recorded
        });
        (base_url, handle)
    }

    fn client(base_url: String) -> GeminiClient {
        let mut settings = Settings::load(None).unwrap();
        settings.gemini_api_key = "test-key".to_owned();
        settings.gemini_api_base_url = base_url;
        settings.decision_concurrency = 1;
        GeminiClient::new(&settings).unwrap()
    }

    #[tokio::test]
    async fn screening_retries_rate_limits_and_reports_safety_blocks_per_record() {
        let scored = r#"{"answers":{"relevance":{"type":"score","score":3.0,"confidence":0.99}}}"#;
        let (base_url, server) = serve(vec![
            (
                429,
                "retry-after: 0\r\n",
                r#"{"error":{"code":429}}"#.to_owned(),
            ),
            (200, "", scored.to_owned()),
            (
                400,
                "",
                r#"{"error":{"code":"safety","message":"blocked"}}"#.to_owned(),
            ),
        ]);
        let decisions = client(base_url)
            .score_records("question", &["first".to_owned(), "second".to_owned()])
            .await
            .unwrap();
        assert_eq!(
            decisions,
            vec![
                RelevanceDecision::Scored(RelevanceScore {
                    score: 1.0,
                    confidence: 0.99
                }),
                RelevanceDecision::Blocked {
                    code: "safety".to_owned()
                },
            ]
        );
        let recorded = server.join().unwrap();
        assert_eq!(recorded.len(), 3);
        assert!(
            recorded
                .iter()
                .all(|request| request.path == "/v1beta/decisions")
        );
        assert!(recorded.iter().all(|request| request.api_key == "test-key"));
        assert_eq!(recorded[1].body["input"], "first");
        assert_eq!(recorded[2].body["input"], "second");
    }

    #[tokio::test]
    async fn embeds_a_page_batch_and_a_query_through_the_documented_endpoints() {
        let directory = tempfile::tempdir().unwrap();
        let image_path = directory.path().join("00001.jpg");
        std::fs::write(&image_path, b"image").unwrap();
        let (base_url, server) = serve(vec![
            (
                200,
                "",
                r#"{"embeddings":[{"values":[0.25,0.5]}]}"#.to_owned(),
            ),
            (200, "", r#"{"embedding":{"values":[1.0]}}"#.to_owned()),
        ]);
        let client = client(base_url);
        let pages = client
            .embed_pages(&[PageModelInput {
                image_path,
                text: "page text".to_owned(),
            }])
            .await
            .unwrap();
        assert_eq!(pages, vec![vec![0.25, 0.5]]);
        assert_eq!(client.embed_query("query").await.unwrap(), vec![1.0]);

        let recorded = server.join().unwrap();
        assert_eq!(
            recorded[0].path,
            "/v1beta/models/gemini-embedding-2:batchEmbedContents"
        );
        assert_eq!(
            recorded[0].body["requests"][0]["content"]["parts"][1]["text"],
            "page text"
        );
        assert_eq!(
            recorded[1].path,
            "/v1beta/models/gemini-embedding-2:embedContent"
        );
    }

    #[tokio::test]
    async fn validation_errors_fail_instead_of_being_treated_as_blocked() {
        let (base_url, server) = serve(vec![(
            400,
            "",
            r#"{"error":{"code":400,"status":"INVALID_ARGUMENT","message":"bad rubric"}}"#
                .to_owned(),
        )]);
        let error = client(base_url)
            .score_records("question", &["only".to_owned()])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bad rubric"));
        server.join().unwrap();
    }
}
