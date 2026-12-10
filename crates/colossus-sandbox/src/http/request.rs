//! Safe request headers, bounded bodies, and create-only WORM audit requests.

use super::*;
use reqwest::{
    Method, Request,
    header::{self, HeaderMap, HeaderValue},
};

pub(super) struct PreparedRequest {
    method: Method,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
}

impl PreparedRequest {
    pub(super) fn network(request: &EffectRequest, limit: u64) -> Result<Self, ExecutionError> {
        if !request.content.is_object() {
            return Err(adapter_failure("HTTP request content must be an object"));
        }
        let method = match request.content.get("method") {
            None => Method::GET,
            Some(value) => value
                .as_str()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| adapter_failure("HTTP method must be a valid method string"))?,
        };
        let mut headers = HeaderMap::new();
        if let Some(value) = request.content.get("headers") {
            let values = value
                .as_object()
                .ok_or_else(|| adapter_failure("HTTP headers must be an object"))?;
            for (name, value) in values {
                let name = match name.to_ascii_lowercase().as_str() {
                    "accept" => header::ACCEPT,
                    "content-type" => header::CONTENT_TYPE,
                    "user-agent" => header::USER_AGENT,
                    _ => {
                        return Err(adapter_failure(
                            "HTTP header is not in the safe adapter allowlist",
                        ));
                    }
                };
                let value = value
                    .as_str()
                    .and_then(|value| HeaderValue::from_str(value).ok())
                    .ok_or_else(|| adapter_failure("HTTP header values must be valid strings"))?;
                headers.append(name, value);
            }
        }
        let body = request
            .content
            .get("body_base64")
            .map(|value| decode_body(value, limit))
            .transpose()?;
        Ok(Self {
            method,
            headers,
            body,
        })
    }

    pub(super) fn worm(
        request: &EffectRequest,
        url: &Url,
        obligations: &PolicyObligations,
    ) -> Result<Self, ExecutionError> {
        if request.content.get("method").and_then(Value::as_str) != Some("PUT")
            || request.content.get("create_only").and_then(Value::as_bool) != Some(true)
        {
            return Err(adapter_failure(
                "WORM audit export requires an explicit create-only PUT",
            ));
        }
        let encoded = request
            .content
            .get("body_base64")
            .ok_or_else(|| adapter_failure("WORM audit export requires a body"))?;
        let body = decode_body(encoded, obligations.max_output_bytes)?;
        let content_hash = request
            .content
            .get("content_sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| adapter_failure("WORM audit export requires a content hash"))?;
        if content_hash != sha256_hex(&body) {
            return Err(adapter_failure(
                "WORM audit export content hash does not match the body",
            ));
        }
        if !url.path().ends_with(&format!("-{content_hash}.json")) {
            return Err(adapter_failure(
                "WORM audit export object key is not bound to the content hash",
            ));
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        headers.insert(
            "x-content-sha256",
            HeaderValue::from_str(content_hash).map_err(adapter_failure)?,
        );
        match request.credential_references.as_slice() {
            [] => {}
            [reference] => {
                let variable = reference.reference.strip_prefix("env:").ok_or_else(|| {
                    adapter_failure("WORM audit credential must be environment-backed")
                })?;
                if obligations.resource_authority != ResourceAuthority::Ambient
                    && !obligations
                        .allowed_environment
                        .iter()
                        .any(|allowed| allowed == variable)
                {
                    return Err(adapter_failure(
                        "WORM audit credential is absent from permit obligations",
                    ));
                }
                let secret = std::env::var(variable).map_err(|_| {
                    adapter_failure(format!("environment variable {variable} is unset"))
                })?;
                if secret.is_empty() {
                    return Err(adapter_failure("resolved WORM audit credential is empty"));
                }
                let mut authorization = HeaderValue::from_str(&format!("Bearer {secret}"))
                    .map_err(|_| adapter_failure("invalid WORM audit authorization header"))?;
                authorization.set_sensitive(true);
                headers.insert(header::AUTHORIZATION, authorization);
            }
            _ => {
                return Err(adapter_failure(
                    "WORM audit export accepts at most one credential reference",
                ));
            }
        }
        Ok(Self {
            method: Method::PUT,
            headers,
            body: Some(body),
        })
    }

    pub(super) fn follows_redirects(&self) -> bool {
        matches!(self.method, Method::GET | Method::HEAD) && self.body.is_none()
    }

    pub(super) fn may_mutate(&self) -> bool {
        !self.method.is_safe() || self.body.is_some()
    }

    pub(super) fn take_request(&mut self, url: &Url) -> Request {
        let mut request = Request::new(self.method.clone(), url.clone());
        *request.headers_mut() = self.headers.clone();
        *request.body_mut() = self.body.take().map(Into::into);
        request
    }
}

fn decode_body(value: &Value, limit: u64) -> Result<Vec<u8>, ExecutionError> {
    let encoded = value
        .as_str()
        .ok_or_else(|| adapter_failure("HTTP request body must be a base64 string"))?;
    let body = BASE64
        .decode(encoded)
        .map_err(|_| adapter_failure("HTTP request body is not valid base64"))?;
    if u64::try_from(body.len()).map_err(adapter_failure)? > limit {
        return Err(adapter_failure(
            "HTTP request body exceeds the permitted bound",
        ));
    }
    Ok(body)
}
