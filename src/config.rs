use std::env;
use std::path::Path;

use anyhow::{Context, Result, bail};
use url::Url;

pub const EMBED_MODEL: &str = "gemini-embedding-2";
pub const DECISION_MODEL: &str = "gemini-decision-2";
/// Output sizes Google recommends for Gemini Embedding 2; smaller sizes are renormalized.
pub const SUPPORTED_VECTOR_SIZES: [usize; 3] = [768, 1536, 3072];
const DECISION_MEDIA_RESOLUTIONS: [&str; 3] = ["low", "medium", "high"];

#[derive(Clone, Debug)]
pub struct Settings {
    pub gemini_api_key: String,
    pub embed_model: String,
    pub decision_model: String,
    pub gemini_api_base_url: String,
    pub openalex_api_key: String,
    pub semantic_scholar_api_key: String,
    pub elsevier_api_key: String,
    pub contact_email: String,
    pub qdrant_url: String,
    pub qdrant_api_key: String,
    pub qdrant_collection: String,
    pub vector_size: usize,
    pub timeout_seconds: u64,
    pub download_workers: usize,
    pub embed_batch_size: usize,
    pub decision_concurrency: usize,
    pub decision_media_resolution: String,
    pub max_pdf_bytes: u64,
    pub render_dpi: u16,
    pub jpeg_quality: u8,
}

impl Settings {
    pub fn load(env_file: Option<&Path>) -> Result<Self> {
        let _ = dotenvy::dotenv();
        if let Some(path) = env_file {
            dotenvy::from_path_override(path)
                .with_context(|| format!("load environment file {}", path.display()))?;
        }
        let max_pdf_mib = numeric::<u64>("MAX_PDF_MIB", 200)?;
        let max_pdf_bytes = max_pdf_mib
            .checked_mul(1024 * 1024)
            .context("MAX_PDF_MIB is too large")?;
        let settings = Self {
            gemini_api_key: variable("GEMINI_API_KEY", ""),
            embed_model: variable("GEMINI_EMBED_MODEL_ID", EMBED_MODEL),
            decision_model: variable("GEMINI_DECISION_MODEL_ID", DECISION_MODEL),
            gemini_api_base_url: variable(
                "GEMINI_API_BASE_URL",
                "https://generativelanguage.googleapis.com/v1beta",
            )
            .trim_end_matches('/')
            .to_owned(),
            openalex_api_key: variable("OPENALEX_API_KEY", ""),
            semantic_scholar_api_key: variable("SEMANTIC_SCHOLAR_API_KEY", ""),
            elsevier_api_key: variable("ELSEVIER_API_KEY", ""),
            contact_email: variable("CONTACT_EMAIL", ""),
            qdrant_url: variable("QDRANT_URL", "http://localhost:6333")
                .trim_end_matches('/')
                .to_owned(),
            qdrant_api_key: variable("QDRANT_API_KEY", ""),
            qdrant_collection: variable("QDRANT_COLLECTION", "academic_literature_v3"),
            vector_size: numeric("QDRANT_VECTOR_SIZE", 3072)?,
            timeout_seconds: numeric("HTTP_TIMEOUT_SECONDS", 60)?,
            download_workers: numeric("DOWNLOAD_WORKERS", 4)?,
            embed_batch_size: numeric("GEMINI_EMBED_BATCH_SIZE", 6)?,
            decision_concurrency: numeric("GEMINI_DECISION_CONCURRENCY", 8)?,
            decision_media_resolution: variable("GEMINI_DECISION_MEDIA_RESOLUTION", "medium")
                .to_lowercase(),
            max_pdf_bytes,
            render_dpi: numeric("PDF_RENDER_DPI", 144)?,
            jpeg_quality: numeric("PDF_JPEG_QUALITY", 85)?,
        };
        settings.validate()?;
        Ok(settings)
    }

    pub fn require_gemini(&self) -> Result<()> {
        if placeholder(&self.gemini_api_key) {
            bail!(
                "GEMINI_API_KEY is missing: sign in at https://aistudio.google.com/apikey, create a key, and set GEMINI_API_KEY=<key> in the skill-root .env (or --env-file); never paste the key into chat or commit it. NVIDIA_API_KEY and the NEMOTRON_* settings are no longer read"
            );
        }
        if self.embed_model != EMBED_MODEL {
            bail!("GEMINI_EMBED_MODEL_ID must be {EMBED_MODEL}");
        }
        if self.decision_model != DECISION_MODEL {
            bail!("GEMINI_DECISION_MODEL_ID must be {DECISION_MODEL}");
        }
        Ok(())
    }

    /// Identifies the embedding space and collection that indexed pages belong to. Pages indexed
    /// under a different signature must be embedded again before they can be queried.
    pub fn index_signature(&self) -> String {
        format!(
            "{}|{}|{}",
            self.embed_model, self.vector_size, self.qdrant_collection
        )
    }

    pub fn require_qdrant(&self) -> Result<()> {
        if self.qdrant_url.is_empty() {
            bail!("QDRANT_URL is required");
        }
        if placeholder(&self.qdrant_api_key) {
            if self.qdrant_url.contains("localhost") || self.qdrant_url.contains("127.0.0.1") {
                bail!(
                    "QDRANT_API_KEY is missing: generate a strong local secret (for example, openssl rand -hex 32), set QDRANT_API_KEY=<secret> in the skill-root .env (or --env-file), and let docker-compose.yml read that same value"
                );
            }
            bail!(
                "QDRANT_API_KEY is missing: for Qdrant Cloud, create a Database API key from the cluster's API Keys page (https://qdrant.tech/documentation/cloud/authentication/) and set QDRANT_API_KEY=<key> in the skill-root .env (or --env-file); for another secured deployment, obtain the key from its operator; never paste it into chat or commit it"
            );
        }
        Ok(())
    }

    pub fn require_contact_email(&self) -> Result<()> {
        if self.contact_email.trim().is_empty() || !self.contact_email.contains('@') {
            bail!(
                "CONTACT_EMAIL is required for Crossref polite-pool requests: set CONTACT_EMAIL=<your-email> in the skill-root .env (or --env-file); no token is needed"
            );
        }
        Ok(())
    }

    pub fn require_elsevier(&self) -> Result<()> {
        if placeholder(&self.elsevier_api_key) {
            bail!(
                "ELSEVIER_API_KEY is missing: sign in at https://dev.elsevier.com/, request an API key, and set ELSEVIER_API_KEY=<key> in projects/<slug>/.env (or the file passed with --env-file); never paste the key into chat or commit it. If you do not want ScienceDirect abstract enrichment, keep use_sciencedirect_abstracts=false"
            );
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        if !SUPPORTED_VECTOR_SIZES.contains(&self.vector_size) {
            bail!(
                "QDRANT_VECTOR_SIZE must be 768, 1536, or 3072 for {EMBED_MODEL} (found {}; 2048 belonged to the retired Nemotron index and needs a new collection such as academic_literature_v3)",
                self.vector_size
            );
        }
        validate_api_base_url(&self.gemini_api_base_url)?;
        if self.timeout_seconds == 0 {
            bail!("HTTP_TIMEOUT_SECONDS must be positive");
        }
        if self.download_workers == 0 {
            bail!("DOWNLOAD_WORKERS must be positive");
        }
        // Gemini Embedding 2 documents a limit of six images per request, and every page carries one.
        if !(1..=6).contains(&self.embed_batch_size) {
            bail!("GEMINI_EMBED_BATCH_SIZE must be between 1 and 6");
        }
        if !(1..=64).contains(&self.decision_concurrency) {
            bail!("GEMINI_DECISION_CONCURRENCY must be between 1 and 64");
        }
        if !DECISION_MEDIA_RESOLUTIONS.contains(&self.decision_media_resolution.as_str()) {
            bail!("GEMINI_DECISION_MEDIA_RESOLUTION must be low, medium, or high");
        }
        if self.max_pdf_bytes == 0 {
            bail!("MAX_PDF_MIB must be positive");
        }
        if self.render_dpi == 0 {
            bail!("PDF_RENDER_DPI must be positive");
        }
        if !(1..=100).contains(&self.jpeg_quality) {
            bail!("PDF_JPEG_QUALITY must be between 1 and 100");
        }
        Ok(())
    }
}

fn variable(name: &str, default: &str) -> String {
    env::var(name)
        .unwrap_or_else(|_| default.to_owned())
        .trim()
        .to_owned()
}

fn numeric<T>(name: &str, default: T) -> Result<T>
where
    T: std::str::FromStr + Copy + std::fmt::Display,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    env::var(name)
        .unwrap_or_else(|_| default.to_string())
        .parse()
        .with_context(|| format!("{name} must be a valid positive number"))
}

fn placeholder(value: &str) -> bool {
    value.is_empty() || value.to_lowercase().contains("replace")
}

/// The API key is sent to this host on every request, so only HTTPS (or a loopback test server)
/// is acceptable.
fn validate_api_base_url(value: &str) -> Result<()> {
    let url = Url::parse(value).context("GEMINI_API_BASE_URL must be an absolute URL")?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() == "https" || (url.scheme() == "http" && loopback) {
        return Ok(());
    }
    bail!("GEMINI_API_BASE_URL must use https (http is accepted only for a loopback host)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_keys_are_only_sent_over_https_or_to_loopback() {
        assert!(validate_api_base_url("https://generativelanguage.googleapis.com/v1beta").is_ok());
        assert!(validate_api_base_url("http://127.0.0.1:8080/v1beta").is_ok());
        assert!(validate_api_base_url("http://localhost:8080/v1beta").is_ok());
        assert!(validate_api_base_url("http://example.org/v1beta").is_err());
        assert!(validate_api_base_url("generativelanguage.googleapis.com").is_err());
    }
}
