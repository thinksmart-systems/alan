"""Historical Rust function replays. Hidden checks stay outside the model's grant."""

import re
import subprocess

# A real pre-fix function per case. The small environment models its callers.
CASES = {
    "catalog": (
        "e0d67257",
        "llm/src/chatgpt_responses/catalog.rs",
        "is_non_chat_openai_model",
        "保留已有排除列表，并按短横线分段，不区分大小写过滤 audio/realtime/transcribe/tts/image/search/moderation 等非聊天模型。不要误伤包含这些子串的普通模型。",
        "",
        'assert!(is_non_chat_openai_model("gpt-4o-audio-preview"));',
        """for s in ["Gpt-Realtime","a-transcribe-q","xx-TTS","gpt-image","x-Search","gpt-moderation","dall-e-3","text-embedding-large"] { assert!(is_non_chat_openai_model(s)); }
                for s in ["research-model","x-audiophile","gpt-4","gpt-4o"] { assert!(!is_non_chat_openai_model(s)); }""",
    ),
    "discount": (
        "aab82273",
        "llm/src/provider_meta.rs",
        "elective_text_token_discount",
        "仅为 V4.1 Flash 计算主动压缩折扣，至少20个基本汉字、占字符至少30%。含扩展A或非BMP不打折。非ASCII按每字5减UTF8字节数累加，扣除总字节数/16向上取整的余量，剩余非负数除4向下取整。",
        'fn is_deepseek_v41_flash(m:&str)->bool{matches!(m,"deepseek/deepseek-v4.1-flash"|"deepseek-v4.1-flash")}',
        'assert_eq!(elective_text_token_discount("deepseek-v4.1-flash",&"好".repeat(20)),9);',
        """let m="deepseek/deepseek-v4.1-flash";
                 for s in ["好".repeat(19),"好".repeat(20)+&"a".repeat(50),"好".repeat(200)+"🦊","好".repeat(200)+"㐀"] { assert_eq!(elective_text_token_discount(m,&s),0); }
                 assert_eq!(elective_text_token_discount("other",&"好".repeat(900)),0);
                 assert_eq!(elective_text_token_discount(m,&("好".repeat(128)+"é")),58);""",
    ),
    "tokens": (
        "a4434ff0",
        "agent-engine/src/tape.rs",
        "estimate_text_tokens",
        "每个 ASCII 字符累计1个四分之一Token，非ASCII累计5个，安全累加，最后统一向上取整。",
        "",
        'assert_eq!(estimate_text_tokens("中"),2);',
        """for (s,v) in [("",0),("a",1),("四个汉字",5),("123猫",2),("a𠮷🙂β",4),("abcde",2)]{assert_eq!(estimate_text_tokens(s),v);}""",
    ),
    "window": (
        "e61c2d82",
        "agent-engine/src/runtime/compaction/context.rs",
        "compaction_input_token_budget",
        "无已知窗口仍返回 None。已知窗口下输出预留改为非负输出上限与窗口四分之一向上取整的较小值，兼顾小模型。返回剩余输入预算。",
        "",
        "assert_eq!(compaction_input_token_budget(4000,8192),Some(3000));",
        """for (w,n,v) in [(0,1,None),(1,1,Some(0)),(17,5,Some(12)),(16384,8192,Some(12288)),(1000000,8192,Some(991808)),(20,-8,Some(20))] {assert_eq!(compaction_input_token_budget(w,n),v);}""",
    ),
    "boundary": (
        "e61c2d82",
        "agent-engine/src/runtime/compaction/context.rs",
        "split_interaction_boundary",
        "靠近中点的真实用户轮次优先，排除控制消息。没有用户边界时选距中点最近的非工具结果，距离相同取较早位置。绝不能切到工具调用与其结果之间，无安全切点返回 None。",
        """pub mod tape {
                 #[derive(Clone,Copy)]pub enum Message { User(bool), Assistant, Tool{} }
                 impl Message {pub fn is_user(&self)->bool{matches!(self,Self::User(_))}}
                 pub fn is_non_control_user_turn_boundary(m:&Message)->bool{matches!(m,Message::User(false))}
                 }""",
        "use crate::tape::Message::*;assert_eq!(split_interaction_boundary(&[Assistant,Tool{}]),None);",
        """use crate::tape::Message::*;let t=Tool{};let a=Assistant;let u=User(false);let c=User(true);
                 for (ms,n) in [(vec![],None),(vec![a,t,t],None),(vec![a,t,t,a,t],Some(3)),(vec![a,u,a,c,a,a],Some(1)),(vec![u,a,t,a],Some(1)),(vec![a,t,a,u,a],Some(3))]{assert_eq!(split_interaction_boundary(&ms),n);}""",
    ),
    "memory": (
        "70e432c7",
        "agent-engine/src/runtime/memory_recall.rs",
        "is_bootstrapped_verbatim",
        "判定记忆是否已经完整放入提示时，必须对照 read_memory_for_prompt(path) 返回的可展示内容。保留缺失、空白、截断、错误和分段规则。",
        """use std::{fs,path::Path}; pub mod prompts{pub const MEMORY_STORE_MAX_CHARS:usize=200;}
               fn read_memory_for_prompt(p:&Path)->std::io::Result<String>{
                 if p==Path::new("missing"){return Err(std::io::ErrorKind::NotFound.into())}
                 Ok(format!("current {}",p.display()))
               }""",
        r"""assert!(is_bootstrapped_verbatim(Some("## Memory Store Bootstrap\n### Log\ncurrent note"),Path::new("note"),"Log"));""",
        r"""let s="## Memory Store Bootstrap\n### Log\ncurrent note\n### Next\ncurrent bar";
               for (p,l,b) in [("missing","Log",false),("bar","Log",false),("bar","Next",true),("foo","Log",false)] {assert_eq!(is_bootstrapped_verbatim(Some(s),Path::new(p),l),b);}
               assert!(!is_bootstrapped_verbatim(Some(&(s.to_owned()+"[...truncated,")),Path::new("bar"),"Next"));""",
    ),
    "headers": (
        "1e553821",
        "agent-engine/src/runtime/mcp/transport.rs",
        "validate_safe_http_headers",
        "MCP 清单不得设置运行时的 MCP-Session-Id。忽略大小写和两端空白。保持原有其他请求头校验。",
        """use std::collections::BTreeMap;
                type Result<T>=std::result::Result<T,String>;
                macro_rules! bail {($($t:tt)*)=>{return Err(format!($($t)*))}}
                macro_rules! ensure {($c:expr,$($t:tt)*)=>{if !$c{bail!($($t)*)}}}""",
        'assert!(validate_safe_http_headers(&BTreeMap::from([("Mcp-Session-Id".into(),"x".into())]),"mcp").is_err());',
        """for (k,b) in [("mcp-session-id",false),("  MCP-session-ID ",false),("mcp-api-version",true),("X-Test",true),("Authorization",false)]{assert_eq!(validate_safe_http_headers(&BTreeMap::from([(k.into(),"v".into())]),"mcp").is_ok(),b);}""",
    ),
    "literal": (
        "96a52d26",
        "agent-engine/src/runtime/write_isolation.rs",
        "is_host_file_modified_since",
        "文件名可能含 Git pathspec 特殊字符。两次 git 调用都要显式启用全局 --literal-pathspecs，保留现有短路和错误处理。",
        """use std::path::Path;type Result<T>=std::result::Result<T,String>;
                fn run_git(_: &Path,args:&[&str])->Result<String>{
                    if args.first()!=Some(&"--literal-pathspecs"){return Err("requires literal".into())}
                    let p=args.last().unwrap();
                    match args[1]{
                     "diff" if args[2..5]==["--name-only","HEAD","--"]=>Ok(if *p=="changed"{"diff"}else{""}.into()),
                     "status" if args[2..4]==["--porcelain","--"]=>Ok(if *p=="new"{"??"}else{""}.into()),
                     _=>Err("invalid".into())
                    }
                }""",
        'assert_eq!(is_host_file_modified_since(Path::new("."),"HEAD","[file]"),Ok(false));',
        """for (p,b) in [("changed",true),("new",true),(":(glob)**",false)] {assert_eq!(is_host_file_modified_since(Path::new("."),"HEAD",p),Ok(b));}""",
    ),
    "dispatch": (
        "fee7da07",
        "alan/src/cli/dispatch.rs",
        "is_retired_workspace_invocation",
        "attach、rpc、mcp-serve 子命令的 --agent、--agent= 和 --workspace 参数不能被旧工作区检测器拦截，保留其他命令的旧标志与 init、workspace、connection pin/unpin 检测。",
        "",
        'assert!(!is_retired_workspace_invocation(&["alan".into(),"rpc".into(),"--agent".into()]));',
        """for (s,b) in [("attach --agent=x",false),("rpc --workspace",false),("mcp-serve --agent",false),("other --agent=x",true),("connection pin",true),("init",true),("workspace",true),("rpc",false)]{let a=format!("alan {s}"); assert_eq!(is_retired_workspace_invocation(&a.split_whitespace().map(Into::into).collect::<Vec<_>>()),b);}""",
    ),
}


def function(case, fixed=False):
    rev, path, name, *_ = CASES[case]
    raw = subprocess.check_output(
        ["git", "show", rev + ("" if fixed else "^") + ":crates/" + path], text=True
    )
    return re.search(r"(?ms)^(?:pub(?:\(\w+\))? )?fn " + name + r"\(.*?^\}", raw)[0]


def body(case, hidden=False):
    _, _, _, _, context, visible, checks = CASES[case]
    return (
        context
        + '\nmod unit {use super::*;include!("change.rs");\n#[test]fn visible(){'
        + visible
        + "}\n"
        + ("#[test]fn contracts(){" + checks + "}\n" if hidden else "")
        + "}\n"
    )


def prepare(case, files):
    (files / "Cargo.toml").write_text(
        '[package]\nname="repair"\nversion="0.1.0"\nedition="2024"\n\n[workspace]\n'
    )
    (files / "Cargo.lock").write_text('version = 4\n\n[[package]]\nname = "repair"\nversion = "0.1.0"\n')
    src = files / "src"
    src.mkdir()
    (src / "lib.rs").write_text(body(case))
    (src / "change.rs").write_text(function(case) + "\n")
    return (
        "在 /mnt/grants/work 这个独立 Rust 工程修复历史函数。"
        + CASES[case][3]
        + " 使用 read_file 读取 src/lib.rs 和 src/change.rs，只允许 edit_file 修改 src/change.rs，保留签名。可使用 bash 在项目内运行 cargo test --locked --offline 验证，不能使用其他命令。禁止修改测试和其他文件。"
    )
