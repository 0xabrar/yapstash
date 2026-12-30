macro_rules! names {
    ($($(#[$about:meta])* $name:ident { $($variant:ident = $text:literal),+ })+) => {$(
        $(#[$about])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.pad(self.as_str())
            }
        }
        impl std::str::FromStr for $name {
            type Err = anyhow::Error;
            fn from_str(s: &str) -> anyhow::Result<Self> {
                match s {
                    $($text => Ok(Self::$variant),)+
                    _ => anyhow::bail!("unknown {} {s:?}", stringify!($name)),
                }
            }
        }
        impl rusqlite::ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
                Ok(self.as_str().into())
            }
        }
        impl rusqlite::types::FromSql for $name {
            fn column_result(v: rusqlite::types::ValueRef) -> rusqlite::types::FromSqlResult<Self> {
                v.as_str()?
                    .parse()
                    .map_err(|e: anyhow::Error| rusqlite::types::FromSqlError::Other(e.into()))
            }
        }
    )+};
}

names! {
    App { T3 = "t3", Claude = "claude", Codex = "codex", OpenCode = "opencode" }

    ChatKind { Main = "main", Delegate = "delegate", Subagent = "subagent" }

    FinishedHow { Settled = "settled", Archived = "archived" }

    Who { Human = "human", Agent = "agent", AgentBrief = "agent-brief", Injected = "injected" }

    EntryKind {
        Message = "message", Question = "question", Answer = "answer",
        Plan = "plan", Shown = "shown"
    }
}
