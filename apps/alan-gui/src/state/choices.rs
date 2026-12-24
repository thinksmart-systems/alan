//! Presentation choices used by launch preferences, views and automation.
use nsh_ui_sdk::{AgentChoice, AgentItem};

macro_rules! impl_agent_choice {
    ($ty:ty { $( $var:ident => $wire:literal, $label:literal $( | $alias:literal )* ; )+ }) => {
        impl AgentChoice for $ty {
            fn to_wire(&self) -> &'static str {
                match self { $( Self::$var => $wire, )+ }
            }
            fn from_wire(raw: &str) -> Option<Self> {
                match raw.trim().to_ascii_lowercase().as_str() {
                    $( $wire $( | $alias )* => Some(Self::$var), )+
                    _ => None,
                }
            }
            fn agent_items() -> Vec<AgentItem> {
                vec![ $( AgentItem::new($wire, $label), )+ ]
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StageTab {
    #[default]
    Conversation,
    Tape,
    Context,
    Usage,
}
impl_agent_choice!(StageTab {
    Conversation => "conversation", "Chat" | "chat";
    Tape => "tape", "Tape";
    Context => "context", "Context" | "mnt" | "mounts";
    Usage => "usage", "Usage" | "budget";
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TapeFilter {
    #[default]
    All,
    Tools,
    Checkpoints,
}
impl_agent_choice!(TapeFilter {
    All => "all", "All";
    Tools => "tools", "Tools" | "tool";
    Checkpoints => "checkpoints", "Checkpoints" | "checkpoint";
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    General,
    Workstation,
    Remote,
    Companion,
    Routing,
    Accounts,
    Pools,
    Mcp,
    Skills,
    Memory,
    Integrations,
}
impl_agent_choice!(SettingsTab {
    General => "general", "General";
    Workstation => "workstation", "Workstation" | "vm";
    Remote => "remote", "Remote";
    Companion => "companion", "Companion";
    Routing => "routing", "Models";
    Accounts => "accounts", "Accounts";
    Pools => "pools", "Pools";
    Mcp => "mcp", "MCP Servers";
    Skills => "skills", "Skills & Packages";
    Memory => "memory", "Memory";
    Integrations => "integrations", "Integrations";
});

/// Appearance preference. `System` follows macOS live.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    /// Resolves the preference against the current system appearance.
    pub fn resolve(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// `System → Light → Dark → System`.
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
}

impl_agent_choice!(ThemeMode {
    System => "system", "System" | "auto";
    Light => "light", "Light";
    Dark => "dark", "Dark" | "black";
});

/// Parses a saved or launch-time theme value; unknown values follow the system.
pub fn parse_theme_mode(raw: &str) -> ThemeMode {
    ThemeMode::from_wire(raw).unwrap_or_default()
}
