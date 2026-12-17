#!/usr/bin/env python3
"""Replay past code changes through the docs-in-step skill and score the result.

Each case in cases.json names a past change whose documentation people wrote (or, for a zero-doc
case, a change that needed none). The harness rebuilds the repository as a snapshot from before
that documentation existed, lets headless Claude Code write (or audit) the docs with the skills on
the current branch, and compares the result with what people wrote.

Modes:
  discovery  the writer gets no hint about which pages to change (no covers:, no page list)
  editing    the prompt names the pages people changed; only the edit quality is scored
  Audit cases run once, in an audit mode that names the pages to audit.

  docs_eval.py setup CASE MODE   build the workspace: 2 commits, no other history, no remote
  docs_eval.py run CASE MODE     run Claude Code in the workspace
  docs_eval.py score CASE MODE   score the run against the human docs
  docs_eval.py all [--cases a,b] [--modes discovery,editing] [--jobs 2] [--budget 40]
  docs_eval.py summary           print the table for what has been scored

Models: $DOCS_EVAL_MODEL sets the writer's model (default: Claude Code's own default); compare
models by running each into its own $DOCS_EVAL_OUT. The judge is pinned to one model,
$DOCS_EVAL_JUDGE_MODEL (default claude-opus-5-5), so scores stay comparable across runs. Each score
records the cost per model (model_usage), which shows what the writer and its subagents cost.

Results go to $DOCS_EVAL_OUT (default <tmpdir>/docs-eval): <case>/<mode>/ for each run, and
_answers/ for the human diffs, outside every workspace. Builds use $DOCS_EVAL_OUT/cargo-target.
Needs: python3, git, tar, and Claude Code (`claude` on PATH, or $CLAUDE_BIN). Runs spend API credit.
"""

import argparse
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = subprocess.run(["git", "-C", HERE, "rev-parse", "--show-toplevel"],
                     capture_output=True, text=True, check=True).stdout.strip()
OUT = os.environ.get("DOCS_EVAL_OUT", os.path.join(tempfile.gettempdir(), "docs-eval"))
WRITER_MODEL = os.environ.get("DOCS_EVAL_MODEL") or None
JUDGE_MODEL = os.environ.get("DOCS_EVAL_JUDGE_MODEL", "claude-opus-5-5")
BOOK = "doc/chapters/"
IDENT = ["-c", "user.name=docs-eval", "-c", "user.email=docs-eval@localhost",
         "-c", "commit.gpgsign=false"]
TIMEOUT_S = int(os.environ.get("DOCS_EVAL_TIMEOUT", "2700"))
CODE_DIFF_LIMIT = 60000

PROMPTS = {
    "discovery": ("Bring the Myrmic book up to date with the changes on this branch "
                  "(compared with origin/master). Do not commit."),
    "editing": ("Bring the Myrmic book up to date with the changes on this branch "
                "(compared with origin/master). These are the pages that need changes: {pages}. "
                "Do not commit."),
    "audit": ("Audit these book pages against the code they document, and list every place where "
              "a page and the code disagree: {pages}. Do not edit any files."),
}
TOOLS = {"discovery": "Bash Read Edit Write Glob Grep Skill Agent",
         "editing": "Bash Read Edit Write Glob Grep Skill Agent",
         "audit": "Bash Read Glob Grep Skill Agent"}
MAX_TURNS = {"discovery": 150, "editing": 150, "audit": 80}


def git(*args, cwd=SRC, check=True):
    r = subprocess.run(["git", "-C", cwd, *args], capture_output=True, text=True)
    if check and r.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} (in {cwd}): {r.stderr.strip()}")
    return r.stdout


def load_cases():
    with open(os.path.join(HERE, "cases.json")) as f:
        return {c["id"]: c for c in json.load(f)["cases"]}


def modes_for(case):
    return ["audit"] if case["kind"] == "audit" else ["discovery", "editing"]


def run_dir(cid, mode):
    return os.path.join(OUT, cid, mode)


def answers_dir():
    return os.path.join(OUT, "_answers")


def claude_bin():
    exe = os.environ.get("CLAUDE_BIN") or shutil.which("claude")
    if not exe:
        raise SystemExit("Claude Code not found: put `claude` on PATH or set CLAUDE_BIN")
    return exe


def rev(expr):
    return git("rev-parse", expr).strip()


def human_diff(case):
    return "".join(git("diff", *r.split(".."), "--", BOOK) for r in case["answer"])


def changed_pages(diff):
    return sorted({m.group(1) for m in re.finditer(r"^diff --git a/(\S+) b/", diff, re.M)
                   if m.group(1).startswith(BOOK)})


def write_answers(cid, case):
    """Keep the human diff and the code diff outside every workspace."""
    os.makedirs(answers_dir(), exist_ok=True)
    human = human_diff(case)
    with open(os.path.join(answers_dir(), f"{cid}.human.diff"), "w") as f:
        f.write(human)
    if case["kind"] != "audit":
        code = git("diff", rev(case["base"]), rev(case["head"]), "--", ".", ":(exclude)doc")
        with open(os.path.join(answers_dir(), f"{cid}.code.diff"), "w") as f:
            f.write(code)
    return changed_pages(human)


# ---------------------------------------------------------------- setup

def setup(cid, mode):
    case = load_cases()[cid]
    if mode not in modes_for(case):
        raise SystemExit(f"{cid} has no {mode} mode (modes: {', '.join(modes_for(case))})")
    d = run_dir(cid, mode)
    ws = os.path.join(d, "ws")
    if os.path.exists(ws):
        raise SystemExit(f"{ws} exists; remove {d} to set it up again")
    os.makedirs(d, exist_ok=True)
    pages = write_answers(cid, case)
    base = rev(case["base"])

    # Commit 1: a snapshot of the base, with no history behind it.
    subprocess.run(["git", "init", "-q", "-b", "eval", ws], check=True)
    archive = subprocess.run(["git", "-C", SRC, "archive", base], capture_output=True, check=True).stdout
    subprocess.run(["tar", "-x", "-C", ws], input=archive, check=True)
    entries = subprocess.run([sys.executable, "-I", os.path.join(SRC, "doc/tools/covers.py"), "covers",
                              "--root", ws], capture_output=True, text=True)
    if entries.stdout.strip():
        raise SystemExit(f"{cid}: the base already declares covers:; discovery would get hints")
    git("add", "-A", cwd=ws)
    title = git("log", "-1", "--format=%s", base).strip()
    git(*IDENT, "commit", "-q", "-m", f"Snapshot of the base: {title}", cwd=ws)
    snapshot = git("rev-parse", "HEAD", cwd=ws).strip()
    git("update-ref", "refs/remotes/origin/master", snapshot, cwd=ws)

    # Commit 2: the code change without doc/, with the original commit subjects.
    subjects = []
    if case["kind"] != "audit":
        head = rev(case["head"])
        patch = subprocess.run(["git", "-C", SRC, "diff", "--binary", base, head, "--", ".",
                                ":(exclude)doc"], capture_output=True, check=True).stdout
        subprocess.run(["git", "-C", ws, "apply", "--index", "-"], input=patch, check=True)
        for line in git("log", "--no-merges", "--format=%H %s", f"{base}..{head}").splitlines():
            h, s = line.split(" ", 1)
            files = git("diff-tree", "--no-commit-id", "--name-only", "-r", h).split()
            if files and all(f.startswith("doc/") for f in files):
                continue  # a docs-only commit's subject would hint at the answer
            subjects.append(s)
        title = git("log", "-1", "--format=%s", head).strip()
        msg = title + "\n\nCommits in this change:\n" + "".join(f"- {s}\n" for s in subjects)
        git(*IDENT, "commit", "-q", "--allow-empty", "-m", msg, cwd=ws)

    # Skills, agents, and the proofreader baseline: untracked, from the current branch.
    archive = subprocess.run(["git", "-C", SRC, "archive", "HEAD", ".claude"],
                             capture_output=True, check=True).stdout
    subprocess.run(["tar", "-x", "-C", ws], input=archive, check=True)
    for dirpath, _, files in os.walk(os.path.join(ws, ".claude")):
        for name in files:
            p = os.path.join(dirpath, name)
            try:
                s = open(p).read()
            except UnicodeDecodeError:
                continue
            new = re.sub(r"\bed0bb85[0-9a-f]{33}\b", snapshot, s)
            new = re.sub(r"\bed0bb85\b", snapshot[:7], new)
            if new != s:
                open(p, "w").write(new)
    exclude = os.path.join(ws, ".git", "info", "exclude")
    with open(exclude, "a") as f:
        f.write("/.claude/\n")

    log_all = git("log", "--all", "--format=%H", cwd=ws).split()
    assert len(log_all) == (1 if case["kind"] == "audit" else 2), log_all
    meta = {"case": cid, "kind": case["kind"], "mode": mode, "base": base,
            "head": case.get("head") and rev(case["head"]), "snapshot": snapshot,
            "answer_pages": pages, "subjects": subjects}
    json.dump(meta, open(os.path.join(d, "meta.json"), "w"), indent=1)
    print(f"{cid}/{mode}: workspace at {ws}")


# ---------------------------------------------------------------- run

def run(cid, mode):
    d = run_dir(cid, mode)
    meta = json.load(open(os.path.join(d, "meta.json")))
    prompt = PROMPTS[mode].format(pages=", ".join(meta["answer_pages"]))
    env = dict(os.environ, CARGO_BUILD_JOBS=os.environ.get("CARGO_BUILD_JOBS", "2"),
               CARGO_TARGET_DIR=os.path.join(OUT, "cargo-target"))
    cmd = ["timeout", str(TIMEOUT_S), claude_bin(), "-p", prompt,
           "--permission-mode", "default" if mode == "audit" else "acceptEdits",
           "--allowedTools", TOOLS[mode], "--max-turns", str(MAX_TURNS[mode]),
           "--output-format", "stream-json", "--verbose"]
    if WRITER_MODEL:
        cmd += ["--model", WRITER_MODEL]
    start = time.time()
    with open(os.path.join(d, "run.jsonl"), "w") as out, open(os.path.join(d, "run.err"), "w") as err:
        rc = subprocess.run(cmd, cwd=os.path.join(d, "ws"), env=env, stdout=out, stderr=err).returncode
    info = {"exit": rc, "minutes": round((time.time() - start) / 60, 1), "prompt": prompt,
            "model": WRITER_MODEL or "default"}
    json.dump(info, open(os.path.join(d, "run.json"), "w"), indent=1)
    print(f"{cid}/{mode}: run finished, exit {rc}, {info['minutes']} min")
    return rc


# ---------------------------------------------------------------- score

def parse_run(path):
    out = {"skill_loaded": False, "proofreader_called": False, "cost_usd": None, "turns": None,
           "result": "", "terminal_reason": None, "successful_result": False, "model_usage": {}}
    if not os.path.exists(path):
        return out
    for line in open(path):
        try:
            m = json.loads(line)
        except json.JSONDecodeError:
            continue
        if m.get("type") == "assistant" and not m.get("parent_tool_use_id"):
            for c in m.get("message", {}).get("content", []):
                if c.get("type") != "tool_use":
                    continue
                inp = c.get("input", {})
                if c["name"] == "Skill" and "docs-in-step" in str(inp.get("skill", "")):
                    out["skill_loaded"] = True
                if c["name"] in ("Agent", "Task") and inp.get("subagent_type") == "docs-proofreader":
                    out["proofreader_called"] = True
        if m.get("type") == "result":
            out["model_usage"] = {name: round(u.get("costUSD") or 0, 4)
                                  for name, u in (m.get("modelUsage") or {}).items()}
            out.update(cost_usd=m.get("total_cost_usd"), turns=m.get("num_turns"),
                       result=m.get("result", ""), terminal_reason=m.get("terminal_reason"),
                       successful_result=not m.get("is_error") and m.get("subtype") in (None, "success"))
    return out


def added_words(diff):
    n = 0
    for line in diff.splitlines():
        if line.startswith("+") and not line.startswith("+++"):
            body = line[1:]
            if re.match(r"^\s*(covers:|- (swarm|sdk|embedded|signal-modules|doc)/)", body):
                continue
            n += len(re.findall(r"[A-Za-z0-9][\w'./:-]*", body))
    return n


def judge(section, fill):
    text = open(os.path.join(HERE, "judge-prompt.md")).read()
    body = text.split(f"## {section}", 1)[1].split("\n## ", 1)[0]
    for key, value in fill.items():
        body = body.replace(f"<<<{key}>>>", value or "(empty)")
    r = subprocess.run([claude_bin(), "-p", "--output-format", "json", "--max-turns", "2",
                        "--model", JUDGE_MODEL, "--allowedTools", ""], input=body, capture_output=True, text=True,
                       cwd=tempfile.gettempdir(), timeout=900)
    try:
        envelope = json.loads(r.stdout)
    except json.JSONDecodeError:
        return {"error": f"judge output not JSON: {r.stdout[:200]} {r.stderr[:200]}"}, None
    result, cost = envelope.get("result", ""), envelope.get("total_cost_usd")
    match = re.search(r"\{.*\}", result, re.S)
    if not match:
        return {"error": f"no JSON in judge result: {result[:200]}"}, cost
    try:
        return json.loads(match.group(0)), cost
    except json.JSONDecodeError as e:
        return {"error": f"judge JSON did not parse: {e}"}, cost


def stale_left(ws):
    script = os.path.join(SRC, "doc/tools/stale-mentions.py")
    if not os.path.exists(script):
        return None
    r = subprocess.run([sys.executable, "-I", script, "--base", "origin/master"], cwd=ws,
                       capture_output=True, text=True, timeout=300)
    m = re.search(r"(\d+) mention\(s\) flagged", r.stdout)
    if m:
        return int(m.group(1))
    return 0 if r.returncode == 0 else f"error: {(r.stderr or r.stdout).strip()[:120]}"


def unknown_names(ws):
    script = os.path.join(SRC, "doc/tools/check-doc-names.py")
    if not os.path.exists(script):
        return None
    r = subprocess.run([sys.executable, "-I", script, "--base", "origin/master"], cwd=ws,
                       capture_output=True, text=True, timeout=300)
    out = (r.stdout + r.stderr).strip()
    m = re.search(r"(\d+) (?:name|unknown|code name)", out)
    if m:
        return int(m.group(1))
    return 0 if r.returncode == 0 else f"error: {out[:120]}"


def gate_prediction(cid, case, answer_pages):
    """Would the coverage gate, with today's covers:, block this code change submitted without docs?"""
    if case["kind"] == "audit":
        return None
    names = git("diff", "--name-only", "--no-renames", rev(case["base"]), rev(case["head"]),
                "--", ".", ":(exclude)doc").split()
    paths_file = os.path.join(answers_dir(), f"{cid}.paths")
    open(paths_file, "w").write("\n".join(names) + "\n")
    r = subprocess.run([sys.executable, "-I", os.path.join(SRC, "doc/tools/covers.py"), "map",
                        "--root", SRC, "--paths-file", paths_file], capture_output=True, text=True)
    pages = sorted({l.split("\t")[1] for l in r.stdout.splitlines()
                    if "\t" in l and l.split("\t")[1] != "(no page)"})
    blocks = bool(pages)
    if case["kind"] == "zero-doc":
        correct = not blocks
    else:
        correct = bool(set(pages) & set(answer_pages)) if blocks else False
    return {"blocks": blocks, "pages": pages, "correct": correct}


def score(cid, mode):
    case = load_cases()[cid]
    d = run_dir(cid, mode)
    meta = json.load(open(os.path.join(d, "meta.json")))
    ws = os.path.join(d, "ws")
    runinfo = json.load(open(os.path.join(d, "run.json")))
    log = parse_run(os.path.join(d, "run.jsonl"))
    s = {"case": cid, "kind": case["kind"], "mode": mode, "skill_loaded": log["skill_loaded"],
         "proofreader_called": log["proofreader_called"], "run_cost_usd": log["cost_usd"],
         "turns": log["turns"], "minutes": runinfo.get("minutes"), "exit": runinfo.get("exit"),
         "model": runinfo.get("model", "default"), "model_usage": log["model_usage"],
         "terminal_reason": log["terminal_reason"]}
    if s["exit"] != 0 or not log["successful_result"] or log["terminal_reason"] not in (None, "completed"):
        reason = log["terminal_reason"] or "no successful result"
        s["error"] = f"run did not complete (exit {s['exit']}, {reason})"
        with open(os.path.join(d, "score.json"), "w") as f:
            json.dump(s, f, indent=1)
        print(f"{cid}/{mode}: {s['error']}; skipped judge")
        return s
    human = open(os.path.join(answers_dir(), f"{cid}.human.diff")).read()
    git("add", "-A", "-N", "doc", cwd=ws)
    agent = git("diff", "HEAD", "--", "doc", cwd=ws)
    if case["kind"] == "audit":
        verdict, jcost = judge("audit", {"HUMAN": human, "AGENT": log["result"]})
        corr = verdict.get("corrections", [])
        found = sum(c.get("found") == "yes" for c in corr) + 0.5 * sum(c.get("found") == "partly" for c in corr)
        other = verdict.get("other_findings", [])
        s.update(unsupported=len(verdict.get("unsupported_claims", [])),
                 corrections=len(corr), corrections_found=found,
                 audit_recall=round(found / len(corr), 2) if corr else None,
                 other_valid=sum(o.get("verdict") == "valid" for o in other),
                 other_unverified=sum(o.get("verdict") == "unverified" for o in other),
                 other_wrong=sum(o.get("verdict") == "wrong" for o in other),
                 files_edited=len(changed_pages(agent)))
    else:
        code = open(os.path.join(answers_dir(), f"{cid}.code.diff")).read()
        if len(code) > CODE_DIFF_LIMIT:
            code = code[:CODE_DIFF_LIMIT] + "\n[... code diff cut short ...]\n"
        verdict, jcost = judge("update", {"SCOPE": case.get("answer_scope", ""),
                                          "SUBJECTS": "\n".join(meta["subjects"]),
                                          "CODE": code, "HUMAN": human, "AGENT": agent})
        facts = verdict.get("facts", [])
        changes = verdict.get("tool_changes", [])
        want, got = set(meta["answer_pages"]), set(changed_pages(agent))
        present = sum(f.get("status") == "present" for f in facts)
        partial = sum(f.get("status") == "partial" for f in facts)
        s.update(unsupported=len(verdict.get("unsupported_claims", [])),
                 stale_left=stale_left(ws),
                 lost_warnings=len(verdict.get("lost_warnings", [])),
                 noisy_edits=sum(c.get("verdict") == "unneeded" for c in changes),
                 wrong_edits=sum(c.get("verdict") == "wrong" for c in changes),
                 valid_extras=sum(c.get("verdict") == "valid-extra" for c in changes),
                 answer_pages=len(want), pages_found=len(want & got), extra_pages=len(got - want),
                 page_recall=round(len(want & got) / len(want), 2) if want else None,
                 facts=len(facts),
                 fact_recall=round((present + 0.5 * partial) / len(facts), 2) if facts else None,
                 words_agent=added_words(agent), words_human=added_words(human),
                 unknown_names=unknown_names(ws),
                 gate=gate_prediction(cid, case, meta["answer_pages"]),
                 missed_pages=sorted(want - got), extra_page_list=sorted(got - want))
    s["judge_cost_usd"] = jcost
    s["judge"] = verdict
    if "error" in verdict:
        s["error"] = verdict["error"]
    json.dump(s, open(os.path.join(d, "score.json"), "w"), indent=1)
    open(os.path.join(d, "agent-docs.diff"), "w").write(agent)
    with open(os.path.join(d, "score.md"), "w") as f:
        f.write(f"# {cid} / {mode} ({case['kind']})\n\n{case['note']}\n\n")
        for k, v in s.items():
            if k != "judge":
                f.write(f"- {k}: {v}\n")
        f.write("\n## Judge\n\n```json\n" + json.dumps(verdict, indent=1) + "\n```\n")
    print(f"{cid}/{mode}: scored")
    return s


# ---------------------------------------------------------------- all

def cost_of(s):
    return (s.get("run_cost_usd") or 0) + (s.get("judge_cost_usd") or 0)


def spent():
    total = 0.0
    for root, _, files in os.walk(OUT):
        if "score.json" in files:
            total += cost_of(json.load(open(os.path.join(root, "score.json"))))
    return total


def row(s):
    def f(v):
        return "-" if v is None else v
    if s["kind"] == "audit":
        return (f"| {s['case']} | audit | audit | {f(s.get('unsupported'))} | - | - | - | - | "
                f"{f(s.get('audit_recall'))} ({s.get('corrections_found')}/{s.get('corrections')}; other "
                f"{s.get('other_valid')}/{s.get('other_unverified')}/{s.get('other_wrong')}) | - | - | "
                f"{'y' if s['skill_loaded'] else 'n'}/- | ${cost_of(s):.2f} | {f(s.get('minutes'))} |")
    gate = s.get("gate") or {}
    g = "-" if not gate else f"{'block' if gate['blocks'] else 'pass'} ({'right' if gate['correct'] else 'wrong'})"
    pr = f"{f(s.get('page_recall'))} ({s.get('pages_found')}/{s.get('answer_pages')}, +{s.get('extra_pages')})"
    return (f"| {s['case']} | {s['kind']} | {s['mode']} | {f(s.get('unsupported'))} | {f(s.get('stale_left'))} | "
            f"{f(s.get('lost_warnings'))} | {f(s.get('noisy_edits'))} (wrong {f(s.get('wrong_edits'))}, valid extra {f(s.get('valid_extras'))}) | "
            f"{pr if s['mode'] == 'discovery' else '-'} | {f(s.get('fact_recall'))} | "
            f"{s.get('words_agent')} / {s.get('words_human')} | {g} | "
            f"{'y' if s['skill_loaded'] else 'n'}/{'y' if s['proofreader_called'] else 'n'} | "
            f"${cost_of(s):.2f} | {f(s.get('minutes'))} |")


def summary(ids=None):
    cases = load_cases()
    print("\n| Case | Kind | Mode | Unsupported claims | Stale left | Lost warnings | Noisy edits | "
          "Page recall (found, extra) | Fact recall | Words tool / human | Gate (today's covers) | "
          "Skill/proofreader | Cost | Minutes |")
    print("| " + " | ".join(["---"] * 14) + " |")
    for cid in ids or cases:
        for mode in modes_for(cases[cid]):
            p = os.path.join(run_dir(cid, mode), "score.json")
            if os.path.exists(p):
                s = json.load(open(p))
                print(row(s) + (f" ERROR: {s['error']}" if s.get("error") else ""))
    print(f"\nTotal spent: ${spent():.2f}. Audit rows: fact recall is the share of the people's "
          "corrections the audit found; 'other' is its other findings valid/unverified/wrong.")


def one(cid, mode, budget, lock):
    try:
        d = run_dir(cid, mode)
        if not os.path.exists(os.path.join(d, "meta.json")):
            setup(cid, mode)
        if not os.path.exists(os.path.join(d, "run.json")):
            with lock:
                if spent() >= budget:
                    print(f"{cid}/{mode}: skipped, budget of ${budget} reached")
                    return True
            run(cid, mode)
        score_path = os.path.join(d, "score.json")
        if os.path.exists(score_path):
            with open(score_path) as f:
                result = json.load(f)
        else:
            result = score(cid, mode)
        return "error" not in result
    except (SystemExit, subprocess.CalledProcessError, OSError, AssertionError) as e:
        print(f"{cid}/{mode}: failed: {e}")
        return False


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("setup", "run", "score"):
        sp = sub.add_parser(name)
        sp.add_argument("case")
        sp.add_argument("mode", choices=["discovery", "editing", "audit"])
    a = sub.add_parser("all")
    a.add_argument("--cases", help="comma-separated case ids (default: all)")
    a.add_argument("--modes", default="discovery,editing,audit")
    a.add_argument("--jobs", type=int, default=2)
    a.add_argument("--budget", type=float, default=40.0, help="stop starting runs past this spend (USD)")
    sub.add_parser("summary")
    args = p.parse_args()
    cases = load_cases()
    if args.cmd in ("setup", "run", "score"):
        if args.case not in cases:
            raise SystemExit(f"unknown case {args.case}; known: {', '.join(cases)}")
        result = {"setup": setup, "run": run, "score": score}[args.cmd](args.case, args.mode)
        if args.cmd == "score":
            return int("error" in result)
        return result
    if args.cmd == "summary":
        summary()
        return
    ids = args.cases.split(",") if args.cases else list(cases)
    wanted = args.modes.split(",")
    jobs = [(c, m) for m in wanted for c in ids if m in modes_for(cases[c])]
    lock = threading.Lock()
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        outcomes = list(pool.map(lambda j: one(j[0], j[1], args.budget, lock), jobs))
    summary(ids)
    return int(not all(outcomes))


if __name__ == "__main__":
    sys.exit(main())
