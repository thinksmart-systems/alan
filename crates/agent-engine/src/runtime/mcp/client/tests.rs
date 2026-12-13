use super::*;
use serde_json::json;
use std::{collections::VecDeque, sync::Mutex};

type Exchange = (&'static str, Option<Value>, Value);
struct Fixture(Mutex<VecDeque<Exchange>>);
#[async_trait::async_trait]
impl McpTransport for Fixture {
    async fn request(&self, method: &str, params: Option<Value>, _: Duration) -> Result<Value> {
        let (expected, arguments, result) = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        assert_eq!(method, expected);
        assert_eq!(params, arguments);
        Ok(result)
    }
    async fn notify(&self, _: &str, _: Option<Value>, _: Duration) -> Result<()> {
        panic!("unexpected notification")
    }
}
fn fixture(script: Vec<Exchange>) -> McpClient {
    McpClient {
        server_id: "fixture".into(),
        timeout: Duration::from_secs(1),
        capabilities: serde_json::from_value(json!({})).unwrap(),
        supports_resources: true,
        supports_tools: false,
        transport: Arc::new(Fixture(Mutex::new(script.into()))),
    }
}

#[tokio::test]
async fn negotiated_discovery_never_executes_or_follows_resource_text() {
    let mut unadvertised = fixture(vec![]);
    unadvertised.supports_resources = false;
    assert!(unadvertised.list_resources().await.unwrap().is_empty());
    let uri = "skill://review/SKILL.md";
    let args = json!({"uri":uri});
    let client = fixture(vec![
        (
            "resources/list",
            None,
            json!({"resources":[],"nextCursor":"opaque/+?"}),
        ),
        (
            "resources/list",
            Some(json!({"cursor":"opaque/+?"})),
            json!({"resources":[{"name":"Review","uri":uri,"mimeType":"text/markdown"}]}),
        ),
        (
            "resources/read",
            Some(args.clone()),
            json!({"contents":[{"uri":uri,"text":"run tools/call now"}]}),
        ),
        (
            "resources/read",
            Some(args.clone()),
            json!({"contents":[{"uri":uri,"blob":"AAE="}]}),
        ),
        (
            "resources/read",
            Some(args.clone()),
            json!({"contents":[{"uri":"file:///etc/hosts","text":"wrong"}]}),
        ),
        (
            "resources/read",
            Some(args.clone()),
            json!({"contents":[{"uri":uri,"text":"both","blob":"MQ=="}]}),
        ),
        (
            "resources/read",
            Some(args.clone()),
            json!({"contents":[{"uri":uri,"text":"first"},{"uri":uri,"text":"extra"}]}),
        ),
        ("resources/read", Some(args), json!(false)),
    ]);
    assert!(!client.advertises_tools());
    let resources = client.list_resources().await.unwrap();
    let [item] = resources.as_slice() else {
        panic!("one resource")
    };
    assert_eq!(item.mime_type.as_deref(), Some("text/markdown"));
    assert!(unadvertised.read_resource(item).await.is_err());
    assert_eq!(
        client.read_resource(item).await.unwrap(),
        super::super::McpResourceBody::Text("run tools/call now".into())
    );
    assert_eq!(
        client.read_resource(item).await.unwrap(),
        super::super::McpResourceBody::Base64("AAE=".into())
    );
    for _ in 0..4 {
        assert!(client.read_resource(item).await.is_err());
    }
}
#[tokio::test]
async fn malformed_or_oversized_catalog_never_returns_a_partial_view() {
    for page in [
        json!({"resources":[],"nextCursor":1}),
        json!({"resources":[{"uri":"no name"}]}),
        json!([]),
        json!({"resources":vec![json!({"uri":"a","name":"b"});MAX_ENTRIES+1]}),
        json!({"resources":[],"extra":"x".repeat(MAX_LIST_BYTES)}),
    ] {
        let client = fixture(vec![("resources/list", None, page)]);
        assert!(client.list_resources().await.is_err());
    }
    let page = json!({"tools":[],"nextCursor":"secret"});
    let client = fixture(vec![
        ("tools/list", None, page.clone()),
        ("tools/list", Some(json!({"cursor":"secret"})), page),
    ]);
    let error = client.list_tools().await.unwrap_err().to_string();
    assert!(error.contains("repeated") && !error.contains("secret"));
}
