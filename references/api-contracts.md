# External API contracts

Read this file before changing endpoints, payload formats, model IDs, or collection dimensions.
Recheck authoritative vendor documentation when APIs may have changed.

## Gemini API

Use the Gemini Developer API (`v1beta`):

- query embedding: `POST {base}/models/gemini-embedding-2:embedContent`
- page embeddings: `POST {base}/models/gemini-embedding-2:batchEmbedContents`
- relevance decisions: `POST {base}/decisions` with model `gemini-decision-2`
- base: `https://generativelanguage.googleapis.com/v1beta`
- authentication: `x-goog-api-key: $GEMINI_API_KEY`; never put the key in a URL

### Embeddings

Gemini Embedding 2 has no `task_type` field and aggregates every part of one `Content` into a
single vector. Embed each digital page as one `Content` holding the complete rendered page as
`inlineData` followed by its embedded native text, with no task prefix; send only the image for
pages whose native text is empty. Put one `Content` per page in `batchEmbedContents` to receive
one vector per page in request order. Embed retrieval questions as text prefixed with
`task: search result | query: `.

Send `outputDimensionality` equal to `QDRANT_VECTOR_SIZE` on every request. The default is 3072;
768 and 1536 are the other recommended sizes and are returned already normalized. Input is limited
to 8,192 tokens and silently truncated beyond that, which is why the image goes before the text.
Supported page-image formats are JPEG and PNG; keep each below 15 MiB. The model documents a limit
of six images per request, so `GEMINI_EMBED_BATCH_SIZE` is capped at six pages.

The model also accepts `application/pdf`, but only one file of at most six pages per request, and
Google recommends one page per embedding. Treat the PDF as the source document and keep rendering
each complete page with PDFium: page units are required either way, and the rendered image is the
checksummed artifact shared by embedding, reranking, and human verification. Extract only the
embedded native text layer for the same page; do not OCR locally or create semantic text chunks.
The image preserves layout, tables, charts, formulas, figures, and text-order information that
native extraction can lose.

Vectors from different embedding models are incompatible. The workspace stores an index signature
(model, vector size, collection) in SQLite `workspace_meta`; `ingest` re-queues every page when it
changes and `query` refuses to search a corpus whose signature differs from the configuration.
Use a new collection name whenever the model or vector size changes.

### Decisions

Gemini Decision 2 returns calibrated probabilities instead of text and bills input tokens only.
Send one request per candidate: the candidate (a screening passage, or a page as a `text` block
plus an `image` block with `data`, `mime_type`, and `resolution`) is the shared `input`, and a
single `score` question carries the research question or query in `instructions` and a four-level
linear rubric in `criteria`. Read `answers.relevance.score`, divide it by the highest level index,
and keep `confidence`. Keep untrusted document content in `input` and the trusted query in the
question. For image-only pages, omit the text block rather than sending an empty string.

One candidate per request keeps a score independent of the other candidates in a run, which
`min_relevance_score` thresholds and resumed runs rely on. Run requests concurrently up to
`GEMINI_DECISION_CONCURRENCY`. The Decisions API has no batch mode, context caching, or flex tier.

HTTP 400 with a string `error.code` such as `safety`, `prohibited_content`, `blocklist`,
`image_safety`, or `content_blocked` means the input was refused and a retry cannot succeed:
reject that record with the code as its reason, or rank that page last, and continue. Any other
400 is a request defect and must fail. Retry 429 and 5xx responses, honoring `Retry-After` or the
`retryDelay` in the error details. Thresholds tuned on another model, including Gemini Decision 1,
must be recalibrated.

A page image costs about 266 input tokens at `low`, 532 at `medium`, and more at `high`
resolution, in addition to its text. Free-tier keys have small tokens-per-minute quotas, and
Google may use free-tier inputs to improve its products; use a paid-tier key for licensed or
unpublished material.

The `gemini-api` command-line client can exercise the same Decisions contract for manual
checks (`gemini-api decide --body @request.json -o json`, version 0.7.0 or later). It has no
embedding command, so it cannot replace the coordinator's embedding calls.

## Qdrant

Run Qdrant with `docker-compose.yml`, pinned to `qdrant/qdrant:v1.18.2`. In the default container
workflow, use one Compose project, private network, Qdrant container, and Qdrant volume per paper;
publish no host port. Use one collection within that instance with a named `content` vector,
cosine distance, on-disk vectors, and on-disk payloads. Read
[project-isolation.md](project-isolation.md) before changing this boundary.

Persist one random `corpus_id` in each workspace's SQLite `workspace_meta`. Include `corpus_id`
and the local `page_id` in every payload. Derive the Qdrant point UUID from both values so equal
works in different corpora cannot overwrite each other. Every vector query must read the selected
workspace and include an exact `corpus_id` match filter; never expose an unscoped search path. This
filter remains mandatory for custom or cloud deployments that share a Qdrant server.

Create payload indexes only for frequent filters:

- `corpus_id`: keyword
- `work_id`: keyword
- `record_type`: keyword
- `citation.DOI`: keyword
- `publication_year`: integer
- `quality.tier`: keyword

Use deterministic corpus-scoped UUID point IDs so retries are idempotent. Wait for upserts before
marking SQLite pages as indexed. When migrating legacy data, use the new
`academic_literature_v3` collection and queue every legacy page for re-ingestion.

## Scholarly sources

- OpenAlex: require `OPENALEX_API_KEY`; obtain it from <https://openalex.org/settings/api>, use
  cursor paging, and retain raw work objects.
- Crossref: use the polite pool by supplying `CONTACT_EMAIL`; use it as the authoritative DOI
  citation enrichment source.
- arXiv: respect the API delay and treat repository PDFs as authorized submitted versions.
- Semantic Scholar: enrich citations and open-access locations only when an API key is available.
- ScienceDirect Article Retrieval: only after explicit opt-in, send the user's
  `ELSEVIER_API_KEY` as `X-ELS-APIKey` to
  `https://api.elsevier.com/content/article/doi/{doi}` with `view=META_ABS` and JSON output. Use
  `dc:description` only after `prism:doi` or the DOI-form `dc:identifier` matches the requested
  normalized DOI. Treat 403, 404, and an absent description as unavailable metadata; never turn
  this abstract option into a full-text request or page-scraping path.

Never treat a Crossref TDM link alone as proof of open access. Authorize downloads only from an
open-access metadata assertion, an open license, or a recognized public repository. Never use
Sci-Hub, bypass access controls, or scrape paywalled full text.

When the user explicitly enables paywalled searching, return public DOI and publisher landing
URLs only. The user must authenticate and download through lawful access, save the PDF at the
coordinator-provided path, and confirm completion. Do not receive or automate their credentials.

## Authoritative documentation

- Gemini embeddings guide and `embedContent` reference:
  <https://ai.google.dev/gemini-api/docs/embeddings> and
  <https://aistudio.google.com/api-reference/embeddings/embed-content>
- Gemini Decisions API guide and Gemini Decision 2 model page:
  <https://aistudio.google.com/docs/decisions-api> and
  <https://aistudio.google.com/docs/models/gemini-decision-2>
- Gemini API rate limits and media resolution:
  <https://aistudio.google.com/docs/rate-limits> and
  <https://aistudio.google.com/docs/media-resolution>
- Qdrant installation and monitoring:
  <https://qdrant.tech/documentation/installation/> and
  <https://qdrant.tech/documentation/ops-monitoring/monitoring/>
- Crossref REST API and text/data-mining guidance:
  <https://www.crossref.org/documentation/retrieve-metadata/rest-api/> and
  <https://www.crossref.org/documentation/retrieve-metadata/rest-api/text-and-data-mining/>
- OpenAlex API overview: <https://docs.openalex.org/>
- arXiv API user manual: <https://info.arxiv.org/help/api/user-manual.html>
- Semantic Scholar Academic Graph API:
  <https://api.semanticscholar.org/api-docs/graph>
- Elsevier API authentication and ScienceDirect Article Retrieval:
  <https://dev.elsevier.com/tecdoc_api_authentication.html> and
  <https://dev.elsevier.com/documentation/ArticleRetrievalAPI.wadl>
