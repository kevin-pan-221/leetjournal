//! Today's plan: a warm-up, a main problem and a review, chosen from the user's own history.
//!
//! Every finished session gets a "struggle" score from its outcome, confidence, mistake tags
//! and whether it ran long for its difficulty. Those scores drive three things:
//! - topic weakness (smoothed average per category, plus recently abandoned sessions),
//! - a spaced-review ladder for solved problems (2, 5, 12, 30, 75 days),
//! - which unsolved problem to try next (retry failures, weak topics, topics in progress).
//!
//! The plan is computed once per day and stored in `daily_plan`, so it does not shuffle
//! while the app is open, and each pick carries the reason it was chosen.
use crate::error::AppResult;
use chrono::{DateTime, Local, NaiveDate};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

pub const WARM_UP: &str = "Warm-up";
pub const MAIN: &str = "Main problem";
pub const REVIEW: &str = "Review";
pub const PICKED_BY_YOU: &str = "Picked by you";

const INTERVALS: [i64; 5] = [2, 5, 12, 30, 75];

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: String,
    pub category: String,
    pub category_order: i32,
    pub order_index: i32,
    pub difficulty: String,
    pub curriculum: bool,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub problem_id: String,
    pub date: NaiveDate,
    pub outcome: String,
    pub confidence: Option<i32>,
    pub duration_seconds: Option<i64>,
    pub mistakes: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub kind: &'static str,
    pub problem_id: String,
    pub reason: String,
}

pub struct History {
    pub problems: Vec<Candidate>,
    pub sessions: Vec<Session>,
    /// Problems opened but never finished, with the day they were started.
    pub unfinished: Vec<(String, NaiveDate)>,
}

fn success(outcome: &str) -> bool {
    outcome == "Easy" || outcome == "Solved"
}

fn target_minutes(difficulty: &str) -> i64 {
    match difficulty {
        "Easy" => 20,
        "Hard" => 50,
        _ => 35,
    }
}

/// 0 = effortless, 1 = could not solve.
fn struggle(session: &Session, difficulty: &str) -> f64 {
    let mut score = match session.outcome.as_str() {
        "Easy" => 0.0,
        "Solved" => 0.1,
        "Struggled" => 0.6,
        "Needed hint" => 0.7,
        "Couldn't solve" => 1.0,
        _ => 0.5,
    };
    score += (session.mistakes as f64 * 0.15).min(0.45);
    if let Some(confidence) = session.confidence.filter(|c| *c < 4) {
        score += f64::from(4 - confidence) * 0.1;
    }
    if session
        .duration_seconds
        .is_some_and(|d| d > target_minutes(difficulty) * 60)
    {
        score += 0.2;
    }
    score.clamp(0.0, 1.0)
}

/// Small deterministic noise so near-ties rotate from day to day.
fn jitter(today: NaiveDate, id: &str) -> f64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in today.to_string().bytes().chain(id.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash % 1000) as f64 / 1000.0 * 0.25
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn days_ago(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        n => format!("{n} days ago"),
    }
}

#[derive(Default)]
struct Topic {
    sessions: usize,
    struggled: usize,
    struggle_sum: f64,
    abandoned: usize,
    solved: usize,
    total: usize,
}

impl Topic {
    fn weakness(&self) -> f64 {
        ((self.struggle_sum + 0.5 + 0.1 * self.abandoned as f64) / (self.sessions as f64 + 2.0))
            .min(1.0)
    }
    fn weak_note(&self, category: &str) -> Option<String> {
        (self.weakness() >= 0.35 && self.struggled > 0).then(|| {
            format!(
                "{category} is a weak spot ({} of {} needed help)",
                self.struggled,
                plural(self.sessions, "session")
            )
        })
    }
}

struct ProblemState {
    solved: bool,
    last: Option<(NaiveDate, String, f64)>,
    level: usize,
    recently_skipped: bool,
}

pub struct Planner<'a> {
    today: NaiveDate,
    problems: HashMap<&'a str, &'a Candidate>,
    order: Vec<&'a Candidate>,
    topics: HashMap<&'a str, Topic>,
    states: HashMap<&'a str, ProblemState>,
    frontier: i32,
    rank: HashMap<&'a str, usize>,
}

impl<'a> Planner<'a> {
    pub fn new(history: &'a History, today: NaiveDate) -> Self {
        let problems: HashMap<&str, &Candidate> = history
            .problems
            .iter()
            .map(|p| (p.id.as_str(), p))
            .collect();
        let mut sessions: Vec<&Session> = history
            .sessions
            .iter()
            .filter(|s| problems.contains_key(s.problem_id.as_str()))
            .collect();
        sessions.sort_by_key(|s| s.date);
        let mut topics: HashMap<&str, Topic> = HashMap::new();
        let mut states: HashMap<&str, ProblemState> = history
            .problems
            .iter()
            .map(|p| {
                (
                    p.id.as_str(),
                    ProblemState {
                        solved: false,
                        last: None,
                        level: 0,
                        recently_skipped: false,
                    },
                )
            })
            .collect();
        for session in sessions {
            let problem = problems[session.problem_id.as_str()];
            let score = struggle(session, &problem.difficulty);
            let topic = topics.entry(problem.category.as_str()).or_default();
            topic.sessions += 1;
            topic.struggle_sum += score;
            if score >= 0.3 {
                topic.struggled += 1
            }
            let state = states.get_mut(problem.id.as_str()).unwrap();
            if state.solved {
                state.level = if score < 0.3 {
                    (state.level + 1).min(INTERVALS.len() - 1)
                } else if score <= 0.6 {
                    state.level
                } else {
                    0
                };
            } else if success(&session.outcome) {
                state.solved = true;
                state.level = usize::from(score < 0.3);
            }
            state.last = Some((session.date, session.outcome.clone(), score));
        }
        for (id, started) in &history.unfinished {
            let Some(problem) = problems.get(id.as_str()) else {
                continue;
            };
            let age = (today - *started).num_days();
            if age <= 30 {
                topics
                    .entry(problem.category.as_str())
                    .or_default()
                    .abandoned += 1
            }
            let state = states.get_mut(id.as_str()).unwrap();
            let finished_since = state
                .last
                .as_ref()
                .is_some_and(|(date, _, _)| date >= started);
            if age <= 3 && !finished_since {
                state.recently_skipped = true
            }
        }
        let mut order: Vec<&Candidate> = history.problems.iter().filter(|p| p.curriculum).collect();
        order.sort_by_key(|p| (p.category_order, p.order_index));
        let mut rank = HashMap::new();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for problem in &order {
            let topic = topics.entry(problem.category.as_str()).or_default();
            topic.total += 1;
            if states[problem.id.as_str()].solved {
                topic.solved += 1
            } else {
                let next = seen.entry(problem.category.as_str()).or_default();
                rank.insert(problem.id.as_str(), *next);
                *next += 1;
            }
        }
        let frontier = order
            .iter()
            .find(|p| !states[p.id.as_str()].solved)
            .map_or(0, |p| p.category_order);
        Planner {
            today,
            problems,
            order,
            topics,
            states,
            frontier,
            rank,
        }
    }

    fn topic(&self, category: &str) -> &Topic {
        static EMPTY: Topic = Topic {
            sessions: 0,
            struggled: 0,
            struggle_sum: 0.0,
            abandoned: 0,
            solved: 0,
            total: 0,
        };
        self.topics.get(category).unwrap_or(&EMPTY)
    }

    /// Score an unsolved curriculum problem as the next thing to learn, with the reason.
    fn learn_score(&self, problem: &Candidate, warm_up: bool) -> (f64, String) {
        let state = &self.states[problem.id.as_str()];
        let topic = self.topic(&problem.category);
        let weakness = topic.weakness();
        // Only evidence above the no-data baseline (0.25) counts as weakness or strength.
        let mut score = (weakness - 0.25) * 3.0 + jitter(self.today, &problem.id)
            - 0.03 * self.rank.get(problem.id.as_str()).copied().unwrap_or(0) as f64;
        // A topic counts as started once any session in it was finished, solved or not.
        let in_progress = (topic.solved > 0 || topic.sessions > 0) && topic.solved < topic.total;
        let gap = (problem.category_order - self.frontier).max(0) as f64;
        score += if in_progress {
            1.0 - 0.03 * gap
        } else {
            0.3 - 0.1 * gap
        };
        if !warm_up {
            score += match problem.difficulty.as_str() {
                "Easy" => -0.4,
                "Hard" if weakness > 0.4 => -0.6,
                "Hard" => -0.2,
                _ => 0.0,
            };
        }
        let mut reason = None;
        if let Some((date, outcome, _)) = &state.last {
            let days = (self.today - *date).num_days();
            if days >= 2 {
                score += 2.0;
                reason = Some(format!(
                    "Retry · {} {}",
                    outcome.to_lowercase(),
                    days_ago(days)
                ));
            } else {
                score -= 1.0;
            }
        }
        if state.recently_skipped {
            score -= 3.0
        }
        let reason = reason
            .or_else(|| topic.weak_note(&problem.category))
            .unwrap_or_else(|| {
                if in_progress {
                    format!(
                        "Continue {} · {} of {} solved",
                        problem.category, topic.solved, topic.total
                    )
                } else {
                    format!("Next topic · {}", problem.category)
                }
            });
        (score, reason)
    }

    fn best_new(
        &self,
        warm_up: bool,
        taken: &HashSet<&str>,
        avoid: &HashSet<&str>,
    ) -> Option<Pick> {
        let mut best: Option<(f64, &Candidate, String)> = None;
        for problem in self
            .order
            .iter()
            .filter(|p| !self.states[p.id.as_str()].solved && !taken.contains(p.id.as_str()))
        {
            if warm_up && problem.difficulty != "Easy" {
                continue;
            }
            let (mut score, reason) = self.learn_score(problem, warm_up);
            if avoid.contains(problem.category.as_str()) {
                score -= 1.5
            }
            if best.as_ref().is_none_or(|(b, _, _)| score > *b) {
                best = Some((score, problem, reason))
            }
        }
        best.map(|(_, p, reason)| Pick {
            kind: if warm_up { WARM_UP } else { MAIN },
            problem_id: p.id.clone(),
            reason,
        })
    }

    fn best_review(
        &self,
        kind: &'static str,
        easy_only: bool,
        taken: &HashSet<&str>,
        avoid: &HashSet<&str>,
    ) -> Option<Pick> {
        let mut best: Option<(f64, &str, String)> = None;
        for (id, state) in &self.states {
            let Some((last, outcome, score)) = state.last.as_ref().filter(|_| state.solved) else {
                continue;
            };
            let problem = self.problems[id];
            if taken.contains(id) || (easy_only && problem.difficulty != "Easy") {
                continue;
            }
            let interval = INTERVALS[state.level];
            let since = (self.today - *last).num_days();
            if since < interval {
                continue;
            }
            let topic = self.topic(&problem.category);
            // Log scale: once many solves are overdue, shaky ones and weak topics should come first.
            let mut priority = (since as f64 / interval as f64).ln()
                + 2.0 * topic.weakness()
                + 2.0 * score
                + jitter(self.today, id);
            if avoid.contains(problem.category.as_str()) {
                priority -= 1.5
            }
            if best.as_ref().is_none_or(|(b, _, _)| priority > *b) {
                let mut reason = if *score >= 0.3 && success(outcome) {
                    format!("Review · shaky solve {}", days_ago(since))
                } else if *score >= 0.3 {
                    format!("Review · {} {}", outcome.to_lowercase(), days_ago(since))
                } else {
                    format!("Review · last practiced {}", days_ago(since))
                };
                if let Some(note) = topic.weak_note(&problem.category) {
                    reason = format!("{reason}; {note}")
                }
                if kind == WARM_UP {
                    reason = format!("Quick refresher · solved {}", days_ago(since))
                }
                best = Some((priority, id, reason));
            }
        }
        best.map(|(_, id, reason)| Pick {
            kind,
            problem_id: id.into(),
            reason,
        })
    }

    /// Picks the kinds still missing today, avoiding problems and topics already on the plan
    /// and problems swapped away today.
    pub fn fill(&self, fixed: &[(String, String)], skipped: &[String]) -> Vec<Pick> {
        // Problems the planner does not know about cannot be picked anyway.
        let known: Vec<&'a Candidate> = fixed
            .iter()
            .filter_map(|(_, id)| self.problems.get(id.as_str()).copied())
            .collect();
        let mut taken: HashSet<&'a str> = known.iter().map(|p| p.id.as_str()).collect();
        taken.extend(
            skipped
                .iter()
                .filter_map(|id| self.problems.get_key_value(id.as_str()).map(|(k, _)| *k)),
        );
        let mut avoid: HashSet<&'a str> = known.iter().map(|p| p.category.as_str()).collect();
        let has = |kind: &str| fixed.iter().any(|(k, _)| k == kind);
        let mut picks = Vec::new();
        let mut take =
            |pick: Option<Pick>, taken: &mut HashSet<&'a str>, avoid: &mut HashSet<&'a str>| {
                if let Some(pick) = pick {
                    let problem = self.problems[pick.problem_id.as_str()];
                    taken.insert(problem.id.as_str());
                    avoid.insert(problem.category.as_str());
                    picks.push(pick);
                }
            };
        if !has(MAIN) {
            take(self.best_new(false, &taken, &avoid), &mut taken, &mut avoid)
        }
        if !has(REVIEW) {
            take(
                self.best_review(REVIEW, false, &taken, &avoid),
                &mut taken,
                &mut avoid,
            )
        }
        if !has(WARM_UP) {
            let pick = self
                .best_new(true, &taken, &avoid)
                .or_else(|| self.best_review(WARM_UP, true, &taken, &avoid));
            take(pick, &mut taken, &mut avoid)
        }
        picks
    }

    pub fn solved_before_today(&self, id: &str) -> bool {
        self.states
            .get(id)
            .is_some_and(|s| s.solved && s.last.as_ref().is_some_and(|(d, _, _)| *d < self.today))
            && !self.done_today(id)
    }

    pub fn done_today(&self, id: &str) -> bool {
        self.states
            .get(id)
            .and_then(|s| s.last.as_ref())
            .is_some_and(|(d, _, _)| *d == self.today)
    }
}

fn local_date(stamp: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(stamp)
        .map(|d| d.with_timezone(&Local).date_naive())
        .ok()
        .or_else(|| stamp.get(..10).and_then(|d| d.parse().ok()))
}

pub fn migrate(conn: &Connection) -> AppResult<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS plan_skips (date TEXT NOT NULL, problem_id TEXT NOT NULL, PRIMARY KEY(date, problem_id))",
        [],
    )?;
    let sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='daily_plan'",
        [],
        |r| r.get(0),
    )?;
    if sql.contains("'Review'") {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE daily_plan_next (
           date TEXT NOT NULL,
           kind TEXT NOT NULL CHECK(kind IN ('Warm-up','Main problem','Review')),
           problem_id TEXT NOT NULL REFERENCES problems(id),
           reason TEXT NOT NULL DEFAULT '',
           auto INTEGER NOT NULL DEFAULT 0,
           PRIMARY KEY(date, kind)
         );
         INSERT INTO daily_plan_next(date,kind,problem_id,reason) SELECT date,kind,problem_id,'Picked by you' FROM daily_plan;
         DROP TABLE daily_plan;
         ALTER TABLE daily_plan_next RENAME TO daily_plan;",
    )?;
    tx.commit()?;
    Ok(())
}

pub fn load_history(conn: &Connection) -> AppResult<History> {
    let problems = conn
        .prepare(
            "SELECT id,category,category_order,order_index,difficulty,is_curriculum FROM problems
         WHERE is_curriculum=1 OR id IN (SELECT problem_id FROM attempts)",
        )?
        .query_map([], |r| {
            Ok(Candidate {
                id: r.get(0)?,
                category: r.get(1)?,
                category_order: r.get(2)?,
                order_index: r.get(3)?,
                difficulty: r.get(4)?,
                curriculum: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let rows = conn.prepare(
        "SELECT a.problem_id,a.completed_at,COALESCE(a.outcome,''),a.confidence,a.duration_seconds,
           (SELECT COUNT(*) FROM attempt_mistakes m WHERE m.attempt_id=a.id)
         FROM attempts a WHERE a.completed_at IS NOT NULL",
    )?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get::<_, i64>(5)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let sessions = rows
        .into_iter()
        .filter_map(
            |(problem_id, completed, outcome, confidence, duration_seconds, mistakes)| {
                Some(Session {
                    problem_id,
                    date: local_date(&completed)?,
                    outcome,
                    confidence,
                    duration_seconds,
                    mistakes: mistakes as usize,
                })
            },
        )
        .collect();
    let unfinished = conn
        .prepare("SELECT problem_id,started_at FROM attempts WHERE completed_at IS NULL")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter_map(|(id, started)| Some((id, local_date(&started)?)))
        .collect();
    Ok(History {
        problems,
        sessions,
        unfinished,
    })
}

pub struct PlannedItem {
    pub kind: String,
    pub problem_id: String,
    pub reason: String,
    pub done: bool,
}

/// Drops today's pick for `kind` and remembers it, so the next plan read picks something else.
pub fn swap(conn: &Connection, today: NaiveDate, kind: &str) -> AppResult<()> {
    let date = today.to_string();
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO plan_skips(date,problem_id) SELECT date,problem_id FROM daily_plan WHERE date=? AND kind=?",
        params![date, kind],
    )?;
    tx.execute(
        "DELETE FROM daily_plan WHERE date=? AND kind=?",
        params![date, kind],
    )?;
    tx.commit()?;
    Ok(())
}

/// Today's plan, computed on first request of the day and then kept fixed.
/// A problem picked by hand that was already solved on an earlier day is replaced.
pub fn today_plan(conn: &Connection, today: NaiveDate) -> AppResult<Vec<PlannedItem>> {
    let date = today.to_string();
    let history = load_history(conn)?;
    let planner = Planner::new(&history, today);
    let mut fixed: Vec<(String, String)> = conn
        .prepare("SELECT kind,problem_id FROM daily_plan WHERE date=?")?
        .query_map([&date], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let stale: Vec<String> = fixed
        .iter()
        .filter(|(kind, id)| kind != REVIEW && planner.solved_before_today(id))
        .map(|(kind, _)| kind.clone())
        .collect();
    for kind in &stale {
        conn.execute(
            "DELETE FROM daily_plan WHERE date=? AND kind=?",
            params![date, kind],
        )?;
    }
    fixed.retain(|(kind, _)| !stale.contains(kind));
    let skipped: Vec<String> = conn
        .prepare("SELECT problem_id FROM plan_skips WHERE date=?")?
        .query_map([&date], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for pick in planner.fill(&fixed, &skipped) {
        conn.execute(
            "INSERT OR IGNORE INTO daily_plan(date,kind,problem_id,reason,auto) VALUES(?,?,?,?,1)",
            params![date, pick.kind, pick.problem_id, pick.reason],
        )?;
    }
    let mut items: Vec<PlannedItem> = conn
        .prepare("SELECT kind,problem_id,reason FROM daily_plan WHERE date=?")?
        .query_map([&date], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|(kind, problem_id, reason)| PlannedItem {
            done: planner.done_today(&problem_id),
            kind,
            problem_id,
            reason,
        })
        .collect();
    let rank = |kind: &str| {
        [WARM_UP, MAIN, REVIEW]
            .iter()
            .position(|k| *k == kind)
            .unwrap_or(9)
    };
    items.sort_by_key(|item| rank(&item.kind));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn problem(id: &str, category: &str, order: i32, difficulty: &str) -> Candidate {
        Candidate {
            id: id.into(),
            category: category.into(),
            category_order: order,
            order_index: order * 10,
            difficulty: difficulty.into(),
            curriculum: true,
        }
    }
    fn session(id: &str, date: &str, outcome: &str) -> Session {
        Session {
            problem_id: id.into(),
            date: day(date),
            outcome: outcome.into(),
            confidence: Some(4),
            duration_seconds: Some(600),
            mistakes: 0,
        }
    }

    #[test]
    fn struggle_reflects_outcome_confidence_mistakes_and_time() {
        let mut s = session("a", "2026-01-01", "Solved");
        assert!(struggle(&s, "Medium") < 0.2);
        s.confidence = Some(2);
        s.mistakes = 2;
        s.duration_seconds = Some(3600);
        assert!(struggle(&s, "Medium") >= 0.75);
        assert_eq!(
            struggle(&session("a", "2026-01-01", "Couldn't solve"), "Easy"),
            1.0
        );
    }

    #[test]
    fn reviews_follow_the_ladder_and_reset_after_a_failure() {
        let history = History {
            problems: vec![
                problem("a", "Arrays", 1, "Medium"),
                problem("b", "Graphs", 2, "Medium"),
            ],
            sessions: vec![
                session("a", "2026-01-01", "Solved"),
                session("b", "2026-01-01", "Solved"),
                session("b", "2026-01-06", "Couldn't solve"),
            ],
            unfinished: vec![],
        };
        // a: solved cleanly → level 1 (5 days). b: failed a review → level 0 (2 days).
        let planner = Planner::new(&history, day("2026-01-05"));
        assert_eq!(
            planner.best_review(REVIEW, false, &HashSet::new(), &HashSet::new()),
            None
        );
        let planner = Planner::new(&history, day("2026-01-08"));
        let pick = planner
            .best_review(REVIEW, false, &HashSet::new(), &HashSet::new())
            .unwrap();
        assert_eq!(pick.problem_id, "b");
        assert!(
            pick.reason
                .starts_with("Review · couldn't solve 2 days ago"),
            "{}",
            pick.reason
        );
    }

    #[test]
    fn main_prefers_retries_and_weak_topics_and_avoids_recent_skips() {
        let problems = vec![
            problem("arr1", "Arrays", 1, "Medium"),
            problem("arr2", "Arrays", 1, "Medium"),
            problem("graph1", "Graphs", 5, "Medium"),
            problem("graph2", "Graphs", 5, "Medium"),
            problem("easy", "Stack", 2, "Easy"),
        ];
        let mut history = History {
            problems,
            sessions: vec![session("graph1", "2026-01-01", "Needed hint")],
            unfinished: vec![],
        };
        let planner = Planner::new(&history, day("2026-01-10"));
        let pick = planner
            .best_new(false, &HashSet::new(), &HashSet::new())
            .unwrap();
        assert_eq!(pick.problem_id, "graph1");
        assert_eq!(pick.reason, "Retry · needed hint 9 days ago");
        // Abandoning it yesterday moves it aside; the weak Graphs topic still wins.
        history
            .unfinished
            .push(("graph1".into(), day("2026-01-09")));
        let planner = Planner::new(&history, day("2026-01-10"));
        let pick = planner
            .best_new(false, &HashSet::new(), &HashSet::new())
            .unwrap();
        assert_eq!(pick.problem_id, "graph2");
        assert!(
            pick.reason.starts_with("Graphs is a weak spot"),
            "{}",
            pick.reason
        );
    }

    #[test]
    fn fill_uses_different_problems_and_topics() {
        let history = History {
            problems: vec![
                problem("arr", "Arrays", 1, "Medium"),
                problem("arr-easy", "Arrays", 1, "Easy"),
                problem("stack-easy", "Stack", 2, "Easy"),
                problem("tree", "Trees", 3, "Medium"),
            ],
            sessions: vec![session("tree", "2025-12-01", "Solved")],
            unfinished: vec![],
        };
        let picks = Planner::new(&history, day("2026-01-10")).fill(&[], &[]);
        let kinds: Vec<_> = picks
            .iter()
            .map(|p| (p.kind, p.problem_id.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![(MAIN, "arr"), (REVIEW, "tree"), (WARM_UP, "stack-easy")]
        );
    }

    #[test]
    fn swapping_a_pick_replaces_it_and_keeps_it_off_today() {
        let conn = crate::db::test_connection();
        let today = day("2026-03-01");
        let main = |conn: &Connection| {
            today_plan(conn, today)
                .unwrap()
                .into_iter()
                .find(|i| i.kind == MAIN)
                .unwrap()
                .problem_id
        };
        let first = main(&conn);
        swap(&conn, today, MAIN).unwrap();
        let second = main(&conn);
        swap(&conn, today, MAIN).unwrap();
        let third = main(&conn);
        assert!(first != second && first != third && second != third);
        let ids: Vec<_> = today_plan(&conn, today)
            .unwrap()
            .into_iter()
            .map(|i| i.problem_id)
            .collect();
        assert!(!ids.contains(&first) && !ids.contains(&second));
        // Skips last one day only.
        let tomorrow = today.succ_opt().unwrap();
        assert!(today_plan(&conn, tomorrow).is_ok());
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM plan_skips WHERE date=?",
                [tomorrow.to_string()],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn near_ties_rotate_between_days() {
        let problems: Vec<_> = (0..20)
            .map(|i| problem(&format!("p{i}"), &format!("T{i}"), 1, "Medium"))
            .collect();
        let history = History {
            problems,
            sessions: vec![],
            unfinished: vec![],
        };
        let picks: HashSet<String> = (1..=10)
            .map(|d| {
                Planner::new(&history, day(&format!("2026-01-{d:02}")))
                    .best_new(false, &HashSet::new(), &HashSet::new())
                    .unwrap()
                    .problem_id
            })
            .collect();
        assert!(picks.len() > 1);
    }
}

#[cfg(test)]
mod preview {
    /// Prints a week of plans for a database copy: PLAN_DB=/path cargo test plan_preview -- --ignored --nocapture
    #[test]
    #[ignore]
    fn plan_preview() {
        let conn = rusqlite::Connection::open(std::env::var("PLAN_DB").unwrap()).unwrap();
        super::migrate(&conn).unwrap();
        let today = chrono::Local::now().date_naive();
        let first = super::today_plan(&conn, today).unwrap();
        let second = super::today_plan(&conn, today).unwrap();
        for (a, b) in first.iter().zip(&second) {
            assert_eq!((&a.kind, &a.problem_id), (&b.kind, &b.problem_id));
            println!(
                "stored  {:<13} {:<45} {} done={}",
                a.kind, a.problem_id, a.reason, a.done
            );
        }
        let history = super::load_history(&conn).unwrap();
        let start = chrono::Local::now().date_naive();
        for offset in 0..7 {
            let today = start + chrono::Duration::days(offset);
            println!("{today}");
            for pick in super::Planner::new(&history, today).fill(&[], &[]) {
                println!(
                    "  {:<13} {:<45} {}",
                    pick.kind, pick.problem_id, pick.reason
                );
            }
        }
    }
}
