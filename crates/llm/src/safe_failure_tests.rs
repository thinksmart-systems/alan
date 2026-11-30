use crate::*;
#[tokio::test]
async fn http_failure_before_stream_start_retains_status_delay_and_safe_kind() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for status in [401, 402, 403, 429, 503] {
        for adapter in ["anthropic", "openai_chat", "openai_responses", "openrouter"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 8192];
                let read = socket.read(&mut request).await.unwrap();
                assert!(read > 0, "empty HTTP request");
                let body = "secret-token account-private https://private.example";
                socket.write_all(format!("HTTP/1.1 {status} Failure\r\nRetry-After: 23\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            });
            let mut client: Box<dyn LlmProvider> = match adapter {
                "anthropic" => Box::new(AnthropicMessagesClient::with_params("test", &url, "test")),
                "openai_chat" => Box::new(OpenAiChatCompletionsClient::official_with_params(
                    "test", &url, "test",
                )),
                "openai_responses" => {
                    Box::new(OpenAiResponsesClient::with_params("test", &url, "test"))
                }
                _ => Box::new(OpenRouterClient::with_params("test", &url, "test").unwrap()),
            };
            let err = client
                .generate_stream(GenerationRequest::new().with_user_message("hello"))
                .await
                .unwrap_err();
            let failure = err.downcast_ref::<ProviderFailure>().unwrap();
            assert_eq!(failure.http_status, Some(status));
            assert_eq!(failure.retry_after_secs, Some(23));
            assert_eq!(failure.kind, ProviderFailureKind::classify_http(status, ""));
            assert_eq!(
                ProviderFailureKind::from_safe_failure_reason(safe_failure_reason(&err)),
                Some(failure.kind)
            );
            assert!(!format!("{err:#?}").contains("secret-token"));
            server.await.unwrap();
        }
    }
}
