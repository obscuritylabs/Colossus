use super::*;

impl GatewayToolExecutor {
    pub(super) async fn execute_network(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        let output = match call.name.as_str() {
            "web.search" => {
                let query = required_tool_string(&call, "query")?.to_owned();
                let limit = optional_tool_u64(&call, "limit")?
                    .map(usize::try_from)
                    .transpose()
                    .map_err(|_| ToolError::InvalidArguments {
                        tool: call.name.clone(),
                        message: "limit is too large".into(),
                    })?
                    .unwrap_or_else(default_search_limit);
                let response = self
                    .search
                    .as_deref()
                    .ok_or_else(|| ToolError::Failed("search provider is unavailable".into()))?
                    .search(
                        "agent",
                        model_actor(&call, &context),
                        SearchRequest { query, limit },
                        context,
                    )
                    .await
                    .map_err(search_tool_error)?;
                serde_json::to_string(&response)
                    .map_err(|error| ToolError::Failed(error.to_string()))?
            }
            "network.http" | "web.fetch" | "docs.fetch" => {
                let url = required_tool_string(&call, "url")?;
                let mut request =
                    crate::direct_effects::http_get_request(model_actor(&call, &context), url);
                request.context = context;
                let result = self
                    .gateway
                    .execute(request, self.http.as_ref())
                    .await
                    .map_err(tool_gateway_error)?;
                let mut text = String::from_utf8(result.bytes)
                    .map_err(|_| ToolError::Failed("network.http returned non-UTF-8".into()))?;
                text.truncate(text.floor_char_boundary(1024 * 1024));
                text
            }
            name => return Err(ToolError::Unknown(name.into())),
        };
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output,
            exit_code: 0,
        })
    }
}
