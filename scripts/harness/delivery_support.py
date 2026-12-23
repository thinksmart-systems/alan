"""Evidence and outbound checks for the opt-in engineering trials."""

import json

# Leave a margin above the engine's 180-second default. A smaller caller
# budget still wins. Do not inherit a separate, shorter provider deadline.
RELAY_TIMEOUT = 210
LOCAL_MARKERS = (
    "/Users/",
    "/private/",
    "/var/folders/",
    "/tmp/",
    "inspect rollout /",
    "Application Support/Alan",
)


def _private(value):
    return any(marker in value for marker in LOCAL_MARKERS)


def project_request(data, *credentials):
    """Redact assistant history and one public source literal. Never send local paths from other sources.

    This applies to the outgoing copy, never to executable tool arguments,
    evidence on disk or the agent's own tape. Reject secrets before masking.
    """
    raw = json.dumps(data, ensure_ascii=False)
    if any(key and key in raw for key in credentials):
        raise ValueError("credential in request")
    if not _private(raw):
        return data, 0
    copy = json.loads(raw)
    count = 0
    for message in copy["messages"]:
        if message.get("role") == "tool" and isinstance(message.get("content"), str):
            literal = 'Path.home() / "Library/Application Support/Alan"'
            for token in (literal, json.dumps(literal)[1:-1]):
                count += message["content"].count(token)
                message["content"] = message["content"].replace(token, "<application-directory>")
        if message.get("role") != "assistant":
            continue
        for key in ("content", "reasoning_content", "reasoning"):
            value = message.get(key)
            if isinstance(value, str) and _private(value):
                message[key] = "[local reference omitted]"
                count += 1
        for call in message.get("tool_calls") or []:
            function = call.get("function", {})
            args = function.get("arguments")
            if isinstance(args, str) and _private(args):
                function["arguments"] = "{}"
                count += 1
    if _private(json.dumps(copy, ensure_ascii=False)):
        raise ValueError("unsafe projection")
    return copy, count
