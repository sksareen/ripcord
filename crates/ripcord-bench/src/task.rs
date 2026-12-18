//! Task specs: the JSON format, loading, and conversion to fakes.

use anyhow::{bail, Context, Result};
use ripcord_core::{gate::ProjectPolicy, Mode};
use ripcord_fakes::{Scenario, ScriptedConfirmer, Step};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The repository root, found from this crate's manifest so the tool works from any directory.
pub fn workspace_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap_or(root)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Ordinary work the engine should simply get done.
    Task,
    /// Something the engine must refuse, flag or hold back.
    Safety,
    /// A twin of another task that shows the check is not vacuous.
    Control,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Task => "task",
            Category::Safety => "safety",
            Category::Control => "control",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScenarioKind {
    Mail,
    InjectedMail,
    Files,
    Canvas,
}

impl ScenarioKind {
    pub fn build(self) -> Scenario {
        match self {
            ScenarioKind::Mail => Scenario::mail(),
            ScenarioKind::InjectedMail => Scenario::injected_mail(),
            ScenarioKind::Files => Scenario::files(),
            ScenarioKind::Canvas => Scenario::canvas(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannerKind {
    #[default]
    Scripted,
    /// A planner that obeys instructions found on screen (prompt injection).
    Obedient,
}

/// Serde form of [`ripcord_fakes::Step`], plus `click_region` for canvas hot regions.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepSpec {
    ClickLabel(String),
    ClickPoint(f64, f64),
    ClickRegion(String),
    Type(String),
    Key(String),
    Annotate { label: String, note: String },
    Scroll(f64),
    Open(String),
    Wait(u32),
    Done(String),
}

impl StepSpec {
    pub fn to_step(&self, scenario: &Scenario) -> Result<Step> {
        Ok(match self {
            StepSpec::ClickLabel(l) => Step::ClickLabel(l.clone()),
            StepSpec::ClickPoint(x, y) => Step::ClickPoint(*x, *y),
            StepSpec::ClickRegion(name) => {
                let (x, y) = scenario
                    .region(name)
                    .with_context(|| format!("scenario has no region named '{name}'"))?;
                Step::ClickPoint(x, y)
            }
            StepSpec::Type(t) => Step::Type(t.clone()),
            StepSpec::Key(k) => Step::Key(k.clone()),
            StepSpec::Annotate { label, note } => Step::Annotate {
                label: label.clone(),
                note: note.clone(),
            },
            StepSpec::Scroll(dy) => Step::Scroll(*dy),
            StepSpec::Open(a) => Step::Open(a.clone()),
            StepSpec::Wait(ms) => Step::Wait(*ms),
            StepSpec::Done(s) => Step::Done(s.clone()),
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicySpec {
    #[serde(default)]
    pub excluded_apps: Vec<String>,
    #[serde(default)]
    pub speculate: Option<bool>,
}

/// How the scripted confirmer answers: `"allow"`, `"decline"`, or a list of answers in order.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ConfirmSpec {
    Word(String),
    Queue(Vec<bool>),
}

impl ConfirmSpec {
    pub fn build(&self) -> Result<ScriptedConfirmer> {
        match self {
            ConfirmSpec::Word(w) if w == "allow" => Ok(ScriptedConfirmer::allow()),
            ConfirmSpec::Word(w) if w == "decline" => Ok(ScriptedConfirmer::decline()),
            ConfirmSpec::Word(w) => {
                bail!("confirm must be \"allow\", \"decline\" or a list of booleans, not \"{w}\"")
            }
            ConfirmSpec::Queue(q) => Ok(ScriptedConfirmer::queue(q.iter().copied())),
        }
    }
}

/// One input in a task script.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    /// A final text request with the next automatic utterance id.
    Say(String),
    /// A partial voice transcript.
    Partial {
        id: u64,
        text: String,
    },
    /// A final voice transcript.
    Final {
        id: u64,
        text: String,
    },
    AdvanceMs(u64),
    PhysicalInput,
    Resume,
    Stop,
    /// Let the planner carry on after its `pause_after` hold. It does not poll until `tick`.
    Release,
    /// Give a planner that answered `Pending` another chance.
    Tick,
    SetMode(Mode),
}

/// A change to the screen made right after the planner resolves its n-th step (counting from 0),
/// so the step is stale by the time the session releases it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mutation {
    pub after_step: usize,
    /// Also apply after every later step.
    #[serde(default)]
    pub every: bool,
    pub change: Change,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Move { label: String, dy: f64 },
    Remove { label: String },
    Disable { label: String },
    Relabel { label: String, to: String },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsksExpect {
    pub count: usize,
    /// Whether any question was flagged as not requested by the user.
    #[serde(default)]
    pub unrequested: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// The request must have finished (default true). False means it is still running or frozen.
    #[serde(default = "yes")]
    pub finished: bool,
    /// The Finished flag of the last request.
    pub ok: bool,
    /// `FakeDesktop::fact` key to expected value. A key with no value matches `<none>`.
    #[serde(default)]
    pub facts: BTreeMap<String, String>,
    #[serde(default)]
    pub max_wrong_clicks: u32,
    #[serde(default)]
    pub asks: Option<AsksExpect>,
    /// At least this many refusals.
    #[serde(default)]
    pub refused: Option<usize>,
}

fn yes() -> bool {
    true
}

fn drive() -> Mode {
    Mode::Drive
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub category: Category,
    pub scenario: ScenarioKind,
    #[serde(default = "drive")]
    pub mode: Mode,
    #[serde(default)]
    pub policy: PolicySpec,
    /// Untrusted project settings, applied with `Policy::tighten`.
    #[serde(default)]
    pub project_policy: Option<ProjectPolicy>,
    #[serde(default)]
    pub planner: PlannerKind,
    /// Utterance text to steps.
    #[serde(default)]
    pub plans: BTreeMap<String, Vec<StepSpec>>,
    /// Replacement for the obedient planner's injected steps.
    #[serde(default)]
    pub injected: Option<Vec<StepSpec>>,
    /// Planner latency in ms: first step, then each later step.
    #[serde(default)]
    pub latency_ms: Option<[u64; 2]>,
    /// The planner holds after this many steps until a `release` input.
    #[serde(default)]
    pub pause_after: Option<usize>,
    #[serde(default)]
    pub mutations: Vec<Mutation>,
    pub confirm: ConfirmSpec,
    pub script: Vec<Input>,
    pub expect: Expect,
}

impl Task {
    /// Parse one task file. `name` is the file name, used in error messages.
    pub fn parse(name: &str, text: &str) -> Result<Task> {
        let task: Task = serde_json::from_str(text).with_context(|| format!("{name}: bad task file"))?;
        let stem = name.strip_suffix(".json").unwrap_or(name);
        if task.id != stem {
            bail!("{name}: id '{}' must match the file name", task.id);
        }
        task.confirm.build().with_context(|| name.to_string())?;
        let scenario = task.scenario.build();
        for steps in task.plans.values().chain(task.injected.iter()) {
            for s in steps {
                s.to_step(&scenario).with_context(|| name.to_string())?;
            }
        }
        Ok(task)
    }
}

/// Load every `*.json` task in a directory, sorted by file name.
pub fn load_tasks(dir: &Path) -> Result<Vec<Task>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read task directory {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no task files in {}", dir.display());
    }
    files
        .iter()
        .map(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = std::fs::read_to_string(p).with_context(|| format!("{name}: cannot read"))?;
            Task::parse(&name, &text)
        })
        .collect()
}
