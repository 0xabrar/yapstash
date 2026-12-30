use clap::{Args as Options, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Search and read saved T3 Code threads after their removal from T3 Code.",
    after_help = "Start with search, then read around what it found. `yapstash search --help` and `yapstash read --help` say more."
)]
pub struct Args {
    #[command(subcommand)]
    pub action: Action,
    /// Fixture home paired with --db. Its contents are ignored
    #[arg(long, global = true)]
    pub home: Option<PathBuf>,
    /// Saved database to query. Pass with --home
    #[arg(long, global = true)]
    pub db: Option<PathBuf>,
    /// Machine-readable results, with everything that could not be read
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Subcommand, Debug)]
pub enum Action {
    Search(Search),
    Read(Read),
    /// Offer search and read to an agent as MCP tools, over standard input and output
    Mcp,
}

/// Find messages or titles in removed T3 Code threads
#[derive(Options, Clone, Debug)]
#[command(after_help = "Examples:
  search --words lock screen wallpaper clock         A chat you vaguely remember, the best match first
  search \"lock screen\" wallpaper --any --who human   Either of two terms, in the owner's words
  search share --who human --by-chat                 Which chats, with counts and last reference
  search --who human --by-chat                       Rank all chats, with the replies after the last human message
  search scoring --titles                            Chats by title, also worker chats
  search --type question --type answer --chat CHAT   Every dialog in one chat
  search --who agent-brief --started-by CHAT         What the agents that a chat started were told

Without options this searches what was said in main chats. Titles and notices are left out. Tool
calls are not saved, except for what one agent told another. Use the T3 reference to read the saved message.
Chats come newest first, and the matches in each in the order they were said.")]
pub struct Search {
    /// Literal text, upper or lower case. Several terms must all be in the same message, unless --any
    pub terms: Vec<String>,
    /// Find chats by whole words instead of exact text, one result for each chat. The chat with the most of the words in one message or its title is first, then the newest. Other endings of a word count too, and not every word has to be there.
    #[arg(long, conflicts_with_all = ["any", "regex", "titles", "count", "by_chat"])]
    pub words: bool,
    /// One of the terms is enough
    #[arg(long)]
    pub any: bool,
    /// The terms are regular expressions. Use \b around a short word, which is otherwise also found inside paths and IDs
    #[arg(long)]
    pub regex: bool,
    /// Who said it. `any` is everyone but injected, which is what programs put into a chat. Notices that name an agent the chat started are in `any` too
    #[arg(long, default_value = "any", value_parser = ["human", "agent", "agent-brief", "injected", "any"])]
    pub who: String,
    /// Only question dialogs, their answers, plans, messages shown mid-turn or plain messages. Repeatable
    #[arg(long = "type", value_parser = ["question", "answer", "plan", "shown", "message"], conflicts_with = "titles")]
    pub types: Vec<String>,
    /// Which chats. Main is the default, and all with --titles or --started-by
    #[arg(long, value_parser = ["main", "delegate", "subagent", "all"])]
    pub kind: Option<String>,
    /// Only chats on this exact saved T3 branch (case sensitive)
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub branch: Option<String>,
    /// Only chats linked to this GitHub pull request. Accepts OWNER/REPO#N or its URL
    #[arg(long, value_name = "OWNER/REPO#N")]
    pub pr: Option<store::PullRequest>,
    /// Only this chat: its ID or the start of it. Repeatable
    #[arg(long)]
    pub chat: Vec<String>,
    /// Only the agents that this chat started, and those that they started
    #[arg(long, value_name = "CHAT", conflicts_with = "chat")]
    pub started_by: Option<String>,
    /// From this UTC date or time on, e.g. 2026-12-17 or 2026-12-17T09:00-05:00
    #[arg(long)]
    pub since: Option<String>,
    /// Up to and including this UTC date or time
    #[arg(long)]
    pub until: Option<String>,
    /// Search titles instead of messages
    #[arg(long)]
    pub titles: bool,
    /// Only the totals
    #[arg(long)]
    pub count: bool,
    /// One line for each chat, most matches first
    #[arg(long)]
    pub by_chat: bool,
    /// Results on a page, 30 if not given, or 10 with --words. With --by-chat, the number of chats
    #[arg(long)]
    pub limit: Option<usize>,
    /// The next page: repeat the same search with the cursor it gave
    #[arg(long)]
    pub cursor: Option<String>,
    /// Whole messages instead of excerpts
    #[arg(long)]
    pub full: bool,
    /// Length of an excerpt in characters
    #[arg(long, conflicts_with = "full", value_parser = clap::value_parser!(u32).range(1..=1000000))]
    pub chars: Option<u32>,
}

/// Read archived T3 Code messages by chat or reference
#[derive(Options, Clone, Debug)]
#[command(after_help = "Examples:
  read CHAT --last 5                  The latest messages, after what is known about the chat
  read CHAT --count                   Only what is known: project, model, dates, and the chats it started
  read t3:ID.N42 --before 2 --after 4  What was said around a reference that a search gave
  read t3:ID.N42 t3:ID.N57            Two messages

CHAT is an ID from a result, or the start of one. Use references from a saved search result.")]
pub struct Read {
    /// Chats, or references from a search
    #[arg(required = true, value_name = "CHAT_OR_REF")]
    pub places: Vec<String>,
    /// How many messages to show before each reference
    #[arg(long, default_value_t = 0)]
    pub before: usize,
    /// How many to show after it
    #[arg(long, default_value_t = 0)]
    pub after: usize,
    /// Only the last N of each chat
    #[arg(long)]
    pub last: Option<usize>,
    /// Who said it. `any` leaves out injected, which is what programs put into a chat, but for notices that name an agent the chat started
    #[arg(long, default_value = "any", value_parser = ["human", "agent", "agent-brief", "injected", "any"])]
    pub who: String,
    /// Only question dialogs, their answers, plans, messages shown mid-turn or plain messages. Repeatable
    #[arg(long = "type", value_parser = ["question", "answer", "plan", "shown", "message"])]
    pub types: Vec<String>,
    /// From this UTC date or time on, e.g. 2026-12-17 or 2026-12-17T09:00-05:00
    #[arg(long)]
    pub since: Option<String>,
    /// Up to and including this UTC date or time
    #[arg(long)]
    pub until: Option<String>,
    /// How many there are, without showing them
    #[arg(long)]
    pub count: bool,
    /// Cut each after this many characters
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1000000))]
    pub chars: Option<u32>,
}
