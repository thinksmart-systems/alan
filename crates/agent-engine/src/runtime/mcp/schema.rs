//! Validation of untrusted tool inputs is local. Discovery cannot request
//! file or network reads via a remote schema reference.
use super::McpRemoteToolDefinition;
use anyhow::{Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

struct LocalOnly;

impl jsonschema::Retrieve for LocalOnly {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external MCP schema references are disabled".into())
    }
}

impl McpRemoteToolDefinition {
    /// Returns the SHA-256 of the exact JSON document advertised by the file bridge.
    pub fn schema_revision(&self) -> Result<String> {
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(
            &self.input_schema,
        )?)))
    }

    /// Check this exact definition before presenting an invocation for
    /// approval and again on the negotiated connection before dispatch.
    /// Schema checks alone grant no authority.
    pub fn validate_invocation(&self, name: &str, revision: &str, arguments: &Value) -> Result<()> {
        ensure!(
            self.name == name && self.schema_revision()? == revision,
            "MCP tool definition changed"
        );
        ensure!(
            self.input_schema["type"] == "object" && arguments.is_object(),
            "expected MCP object input"
        );
        ensure!(
            serde_json::to_vec(&self.input_schema)?.len() <= 256 * 1024
                && serde_json::to_vec(arguments)?.len() <= 64 * 1024,
            "MCP input exceeds limit"
        );
        let validator = jsonschema::options()
            .with_retriever(LocalOnly)
            .with_pattern_options(
                jsonschema::PatternOptions::regex()
                    .size_limit(1 << 20)
                    .dfa_size_limit(1 << 20),
            )
            .build(&self.input_schema)
            .map_err(|_| anyhow::anyhow!("invalid or unsupported MCP schema"))?;
        ensure!(
            validator.is_valid(arguments),
            "MCP arguments do not satisfy schema"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn approval_pins_name_and_schema_and_rejects_invalid_arguments() {
        let mut tool = McpRemoteToolDefinition {
            name: "a.b".into(),
            description: None,
            input_schema: json!({
                "type":"object","required":["name"],"properties":{"name":{"$ref":"#/definitions/name"}},
                "definitions":{"name":{"type":"string","maxLength":8}},"additionalProperties":false
            }),
        };
        let rev = tool.schema_revision().unwrap();
        let args = json!({"name":"ok"});
        tool.validate_invocation("a.b", &rev, &args).unwrap();
        assert!(tool.validate_invocation("a_b", &rev, &args).is_err());
        for value in [
            json!(null),
            json!({}),
            json!({"name":"private input"}),
            json!({"name":"ok","extra":true}),
        ] {
            let err = tool.validate_invocation("a.b", &rev, &value).unwrap_err();
            assert!(!err.to_string().contains("private input"));
        }
        tool.input_schema["additionalProperties"] = json!(true);
        assert!(tool.validate_invocation("a.b", &rev, &args).is_err());
        tool.input_schema["properties"]["name"] = json!({"$ref":"https://fixture.invalid/private"});
        assert!(
            tool.validate_invocation("a.b", &tool.schema_revision().unwrap(), &args)
                .is_err()
        );
    }
}
