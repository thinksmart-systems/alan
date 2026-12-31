//! `/mnt/sys/display` compositor-domain tree (`status`, `events`, `ctl`, `outputs/<name>/*`).

use std::sync::Arc;

use alan_ap::{ErrorCode, Stream};
use async_trait::async_trait;

use crate::compositor::{DisplayControlCommand, SysCompositorBackend};
use crate::server::{SysDomainTree, SysNodeSpec};
use crate::util::{encode_pretty_json, join_lines, parse_single_line_ctl};
use crate::{SysDomain, SysMountPolicy, valid_sys_entry_id};

/// Virtual node inside `/mnt/sys/display`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DisplayNode {
    Root,
    Status,
    Events,
    Ctl,
    OutputsDir,
    OutputDir(String),
    OutputMeta(String),
    OutputBrightness(String),
    OutputCtl(String),
}

/// [`SysDomainTree`] backing `/mnt/sys/display`.
pub struct SysDisplayDomain<B: SysCompositorBackend> {
    backend: Arc<B>,
}

impl<B: SysCompositorBackend> SysDisplayDomain<B> {
    /// Construct `/mnt/sys/display` over `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysCompositorBackend + 'static> SysDomainTree for SysDisplayDomain<B> {
    type Node = DisplayNode;

    fn root(&self) -> Self::Node {
        DisplayNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            DisplayNode::Root => "display".into(),
            DisplayNode::Status => "status".into(),
            DisplayNode::Events => "events".into(),
            DisplayNode::Ctl => "ctl".into(),
            DisplayNode::OutputsDir => "outputs".into(),
            DisplayNode::OutputDir(name) => name.clone(),
            DisplayNode::OutputMeta(_) => "meta.json".into(),
            DisplayNode::OutputBrightness(_) => "brightness".into(),
            DisplayNode::OutputCtl(_) => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            DisplayNode::Root | DisplayNode::OutputsDir | DisplayNode::OutputDir(_) => {
                SysNodeSpec::dir()
            }
            DisplayNode::Status | DisplayNode::OutputMeta(_) | DisplayNode::OutputBrightness(_) => {
                SysNodeSpec::read_only_file()
            }
            DisplayNode::Events => SysNodeSpec::event_stream(),
            DisplayNode::Ctl | DisplayNode::OutputCtl(_) => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        match parent {
            DisplayNode::Root => match name {
                "status" => Ok(DisplayNode::Status),
                "events" => Ok(DisplayNode::Events),
                "ctl" => Ok(DisplayNode::Ctl),
                "outputs" => Ok(DisplayNode::OutputsDir),
                _ => Err(ErrorCode::NotFound),
            },
            DisplayNode::OutputsDir => {
                if !valid_sys_entry_id(name) {
                    return Err(ErrorCode::NotFound);
                }
                let names = self.backend.list_output_names().await?;
                if names.iter().any(|existing| existing == name) {
                    Ok(DisplayNode::OutputDir(name.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            DisplayNode::OutputDir(output) => match name {
                "meta.json" => Ok(DisplayNode::OutputMeta(output.clone())),
                "brightness" => Ok(DisplayNode::OutputBrightness(output.clone())),
                "ctl" => Ok(DisplayNode::OutputCtl(output.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        _policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            DisplayNode::Root => Ok(join_lines([
                "ctl".into(),
                "events".into(),
                "outputs".into(),
                "status".into(),
            ])),
            DisplayNode::Status => encode_pretty_json(&self.backend.display_status().await?),
            DisplayNode::OutputsDir => Ok(join_lines(self.backend.list_output_names().await?)),
            DisplayNode::OutputDir(_) => Ok(join_lines([
                "brightness".into(),
                "ctl".into(),
                "meta.json".into(),
            ])),
            DisplayNode::OutputMeta(name) => {
                encode_pretty_json(&self.backend.display_output(name).await?)
            }
            DisplayNode::OutputBrightness(name) => {
                let meta = self.backend.display_output(name).await?;
                let percent = meta.brightness_percent.ok_or(ErrorCode::Unsupported)?;
                Ok(format!("{percent}\n").into_bytes())
            }
            DisplayNode::Events | DisplayNode::Ctl | DisplayNode::OutputCtl(_) => {
                Err(ErrorCode::NoAccess)
            }
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        _policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        let line = parse_single_line_ctl(bytes)?;
        let cmd = match node {
            DisplayNode::Ctl => parse_top_display_ctl(&line)?,
            DisplayNode::OutputCtl(output) => parse_output_ctl(output, &line)?,
            _ => return Err(ErrorCode::NoAccess),
        };
        self.backend.display_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Display).stream()
    }
}

fn parse_top_display_ctl(line: &str) -> Result<DisplayControlCommand, ErrorCode> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["dpms", target, state] if *target == "all" || valid_sys_entry_id(target) => {
            let on = match *state {
                "on" => true,
                "off" => false,
                _ => return Err(ErrorCode::BadRequest),
            };
            Ok(DisplayControlCommand::Dpms {
                output: (*target).to_string(),
                on,
            })
        }
        ["set-scale", output, raw_scale] if valid_sys_entry_id(output) => {
            let scale = raw_scale
                .parse::<f32>()
                .map_err(|_| ErrorCode::BadRequest)?;
            if !scale.is_finite() || !(0.25..=4.0).contains(&scale) {
                return Err(ErrorCode::BadRequest);
            }
            Ok(DisplayControlCommand::SetScale {
                output: (*output).to_string(),
                scale,
            })
        }
        ["set-mode", output, mode]
            if valid_sys_entry_id(output)
                && !mode.is_empty()
                && mode.len() <= 32
                && (mode.eq_ignore_ascii_case("auto") || mode.contains('x')) =>
        {
            Ok(DisplayControlCommand::SetMode {
                output: (*output).to_string(),
                mode: (*mode).to_string(),
            })
        }
        _ => Err(ErrorCode::BadRequest),
    }
}

fn parse_output_ctl(output: &str, line: &str) -> Result<DisplayControlCommand, ErrorCode> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["set-brightness", raw] => {
            let percent = raw.parse::<u8>().map_err(|_| ErrorCode::BadRequest)?;
            if percent > 100 {
                return Err(ErrorCode::BadRequest);
            }
            Ok(DisplayControlCommand::SetBrightness {
                output: output.to_string(),
                percent,
            })
        }
        _ => Err(ErrorCode::BadRequest),
    }
}
