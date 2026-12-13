#!/usr/bin/env python3
"""Past engine review findings and the review exam: lookup, collection and scoring.
Used by the engine-review-learn skill and by automated reviewers of engine PRs."""
import argparse
import datetime as dt
import json
import os
import random
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, '..', '..'))
HISTORY = os.path.join(HERE, 'history.jsonl')
EXAM = os.path.join(HERE, 'exam.json')
ENGINE = 'rendering/bevy-explorer/'
REPO = 'decentraland/dcl-one'
CHANCE = 5  # four runs of the same rules on 23 held-out PRs differed by up to 4 duplicates between pairs
FIRST = 10


def area(path):
    if not path.startswith(ENGINE):
        return None
    parts = path[len(ENGINE):].split('/')
    if parts[0] == 'docs':
        return None
    if parts[0] == 'source' and len(parts) > 3 and parts[1] in ('crates', 'react-web', 'src', 'deploy'):
        return '/'.join(parts[:3])
    if parts[0] == 'source' and len(parts) > 2:
        return '/'.join(parts[:2])
    return parts[0]


def load_history():
    with open(HISTORY) as f:
        return [json.loads(line) for line in f if line.strip()]


def cmd_history(a):
    files = open(a.files).read().split() if a.files != '-' else sys.stdin.read().split()
    mine = {x for x in map(area, files) if x}
    skip = {int(p) for p in a.exclude.split(',') if p}
    if a.exclude_exam:
        skip |= {c['pr'] for c in json.load(open(EXAM))['cases']}
    rows = []
    for h in load_history():
        if h['pr'] in skip:
            continue
        shared = mine & set(h['areas'])
        if shared:
            rows.append((len(shared) / len(h['areas']), h['pr'], h))
    rows.sort(key=lambda r: (-r[0], -r[1]))
    out = ['# Past code owner findings on the same parts of the engine', '',
           'Blocking findings from earlier engine reviews, on PRs that touched the same areas. Check whether this PR repeats one.', '']
    for _, _, h in rows[:a.limit]:
        out.append(f"- (#{h['pr']}, {h['kind']}) {h['finding']}")
    if not rows:
        out.append('None found.')
    print('\n'.join(out))


def gh(*args):
    r = subprocess.run(['gh', *args], capture_output=True, text=True)
    if r.returncode:
        sys.exit(f'gh {" ".join(args[:2])} failed: {r.stderr.strip()}')
    return r.stdout


def code_owners():
    owners = set()
    for line in open(os.path.join(ROOT, '.github', 'CODEOWNERS')):
        parts = line.split()
        if parts and parts[0].startswith('/' + ENGINE + 'source/crates'):
            owners |= {p.lstrip('@') for p in parts[1:]}
    return owners


def is_bot(user):
    return user['type'] == 'Bot' or user['login'].endswith(('-bot', '[bot]'))


def git(*args):
    return subprocess.run(['git', '-C', ROOT, *args], capture_output=True, text=True).stdout.strip()


def base_of(head):
    base = git('merge-base', 'origin/main', head)
    if base and base != head:
        return base
    for line in git('log', '--first-parent', '--format=%H %P|%s', '-n', '400', head).splitlines():
        ids, subject = line.split('|', 1)
        ids = ids.split()
        if len(ids) >= 3 and 'main' in subject:
            return ids[2]
    return base


def cmd_collect(a):
    owners = code_owners()
    since = a.since or json.load(open(EXAM))['through']['date']
    known = {c['pr'] for c in json.load(open(EXAM))['cases']} | {h['pr'] for h in load_history()}
    query = f'repo:{REPO} is:pr updated:>={since}'
    prs = json.loads(gh('pr', 'list', '-R', REPO, '--state', 'all', '--limit', '500', '--search', query,
                        '--json', 'number,title,author,files'))
    out = []
    for p in prs:
        if p['number'] in known or p['author']['login'] in owners:
            continue
        files = [f['path'] for f in p['files']]
        if not any(f.startswith(ENGINE + 'source/') for f in files):
            continue
        reviews = json.loads(gh('api', f'repos/{REPO}/pulls/{p["number"]}/reviews', '--paginate'))
        first = next((r for r in reviews if r['user']['login'] in owners and r['state'] == 'CHANGES_REQUESTED'
                      and r['submitted_at'][:10] >= since), None)
        if not first:
            approved = next((r for r in reviews if r['user']['login'] in owners and r['state'] == 'APPROVED'
                             and r['submitted_at'][:10] >= since), None)
            if approved and not any(r['user']['login'] in owners and r['state'] == 'CHANGES_REQUESTED' for r in reviews):
                out.append({'pr': p['number'], 'title': p['title'], 'head': approved['commit_id'], 'state': 'approved',
                            'areas': sorted({x for x in map(area, files) if x})})
            continue
        comments = json.loads(gh('api', f'repos/{REPO}/pulls/{p["number"]}/comments', '--paginate'))
        inline = [f"{c['path']}:{c.get('line') or c.get('original_line')}: {c['body']}" for c in comments
                  if c.get('pull_request_review_id') == first['id']]
        bot = [r['state'] for r in reviews if is_bot(r['user']) and r['submitted_at'] <= first['submitted_at']]
        subprocess.run(['git', '-C', ROOT, 'fetch', '-q', 'origin', first['commit_id']], capture_output=True)
        out.append({'pr': p['number'], 'title': p['title'], 'head': first['commit_id'], 'base': base_of(first['commit_id']),
                    'state': 'changes_requested', 'reviewed': first['submitted_at'][:10],
                    'bot_last_vote': bot[-1] if bot else None, 'areas': sorted({x for x in map(area, files) if x}),
                    'review': first['body'], 'inline': inline})
    json.dump(out, sys.stdout, indent=1, ensure_ascii=False)
    print()


def merged(marks, prefix):
    """The marks of a variant's reviews, a finding counting when any of them has it."""
    runs = [m for v, m in marks.items() if v.split('.')[0] == prefix]
    return [('yes' if 'yes' in col else 'partial' if 'partial' in col else 'no') for col in zip(*runs)] if runs else None


def stored_runs(exam):
    """Each held-out case's stored main reviews, by PR, when they were measured with these rules and model."""
    return {j['pr']: j for j in (exam.get('baseline') or {}).get('judged', [])}


def cmd_score(a):
    exam = json.load(open(EXAM))
    cases = {c['pr']: c for c in exam['cases']}
    judged = json.load(open(a.judged))
    stored = stored_runs(exam)
    for j in judged:
        if j['pr'] in stored and not any(v.startswith('main') for v in j['marks']):
            for i, m in enumerate(stored[j['pr']]['runs']):
                j['marks'][f'main.{i + 1}'] = m
    variants = sorted({v.split('.')[0] for j in judged for v in j['marks']})
    print('| Variant | Duplicates found (held-out) | All blocking found by any review (held-out) | Approved PRs blocked |')
    print('| --- | --- | --- | --- |')
    for v in variants:
        dup = dup_all = hit = hit_all = blocked = approved = 0
        for j in judged:
            case = cases.get(j['pr'])
            marks = merged(j['marks'], v)
            if not case or marks is None:
                continue
            if case['split'] == 'approved':
                approved += 1
                blocked += any(r == 'REQUEST_CHANGES' for k, r in j.get('verdicts', {}).items() if k.split('.')[0] == v)
                continue
            if case['split'] != 'held-out':
                continue
            for f, m in zip(case['blocking'], marks):
                hit_all += m == 'yes'
                dup_all += 1
                if f['duplicate']:
                    dup += 1
                    hit += m == 'yes'
        pairs = pair_totals(cases, judged, v)
        found = f'{min(pairs)} to {max(pairs)} of {dup} by pair' if len(pairs) > 1 else f'{hit} of {dup}'
        print(f'| {v} | {found} | {hit_all} of {dup_all} | {blocked} of {approved} |')
    if {'main', 'new'} <= set(variants):
        verdict(cases, judged)


def dup_hits(case, marks):
    return sum(1 for f, m in zip(case['blocking'], marks) if f['duplicate'] and m == 'yes')


def pair_totals(cases, judged, prefix):
    """Duplicates found by each pair of a variant's reviews over the held-out cases every review covers."""
    held = [j for j in judged if cases.get(j['pr'], {}).get('split') == 'held-out']
    names = sorted({v for j in held for v in j['marks'] if v.split('.')[0] == prefix})
    names = [n for n in names if all(n in j['marks'] for j in held)]
    return [sum(dup_hits(cases[j['pr']], merged({x: j['marks'][x], y: j['marks'][y]}, prefix)) for j in held)
            for i, x in enumerate(names) for y in names[i + 1:]]


def verdict(cases, judged):
    new = pair_totals(cases, judged, 'new')
    main = pair_totals(cases, judged, 'main')
    extra_blocks = 0
    for j in judged:
        if cases.get(j['pr'], {}).get('split') == 'approved':
            blocks = {p: any(r == 'REQUEST_CHANGES' for k, r in j.get('verdicts', {}).items() if k.split('.')[0] == p)
                      for p in ('new', 'main')}
            extra_blocks += blocks['new'] - blocks['main']
    if not new or not main:
        print('\nEach variant needs two reviews of every held-out case: main.1, main.2, new.1, new.2.')
        return
    bar = max(main) + 1 if len(main) > 1 else main[0] + CHANCE
    ok = new[0] >= bar and extra_blocks <= 1
    print()
    print(f'New finds {new[0]} duplicates; the current rules found {min(main)} to {max(main)} over {len(main)} pairs of '
          f'reviews; {extra_blocks:+d} approved PRs blocked. {"PASS" if ok else "FAIL"}: a change passes with at least '
          f'{bar} (more than the best pair of current reviews, or {CHANCE} more when there is one pair) and at most '
          f'1 more approved PR blocked.')


def rules_tree(ref='origin/main'):
    return git('rev-parse', ref + ':' + ENGINE + 'docs/guidelines')


def cmd_baseline(a):
    exam = json.load(open(EXAM))
    if a.save:
        judged = json.load(open(a.save))
        exam['baseline'] = {'rules_tree': rules_tree(a.ref), 'model': a.model, 'judged': [
            {'pr': j['pr'], 'runs': [m for v, m in sorted(j['marks'].items()) if v.split('.')[0] == a.variant]}
            for j in sorted(judged, key=lambda j: j['pr'])
            if cases_split(exam, j['pr']) == 'held-out' and any(v.split('.')[0] == a.variant for v in j['marks'])]}
        with open(EXAM, 'w') as f:
            json.dump(exam, f, indent=1, ensure_ascii=False)
            f.write('\n')
        print(f"saved {len(exam['baseline']['judged'])} cases for rules tree {exam['baseline']['rules_tree'][:10]}")
        return
    base = exam.get('baseline') or {}
    same = base.get('rules_tree') == rules_tree() and base.get('model') == a.model
    stored = stored_runs(exam) if same else {}
    held = sorted((c for c in exam['cases'] if c['split'] == 'held-out'), key=lambda c: -c['pr'])
    if a.areas:
        touched = set(a.areas.split(','))
        near = [c for c in held if touched & set(c.get('areas', []))]
        rest = [c for c in held if c not in near]
        held = near + rest[:max(0, a.min_held_out - len(near))]
    held = held[:a.held_out]
    approved = sorted((c for c in exam['cases'] if c['split'] == 'approved'), key=lambda c: -c['pr'])[:a.approved]
    seed = a.seed if a.seed is not None else int(dt.date.today().strftime('%Y%m%d'))
    open_cases = [c for c in held if c['pr'] not in stored or any(
        f['duplicate'] and any(r[i] != 'yes' for r in stored[c['pr']]['runs']) for i, f in enumerate(c['blocking']))]
    first = sorted(random.Random(seed).sample(open_cases, min(FIRST, len(open_cases))), key=lambda c: -c['pr'])
    wanted = first if a.step == 1 else [c for c in held if c not in first] + approved
    todo = [c['pr'] for c in wanted if c['pr'] not in stored]
    passes = 1 if a.quick else 2
    reviews = len(wanted) * passes + len(todo) * passes
    print(json.dumps({'step': a.step, 'seed': seed, 'cases': [c['pr'] for c in wanted], 'main_reviews_needed_for': todo,
                      'reviews': reviews, 'judgments': len(wanted),
                      'estimate': f'about {reviews} reviews and {len(wanted)} judgments; on the plan this was measured on, '
                                  f'100 reviews used about 70% of one 5-hour usage window'}, indent=1))


def cases_split(exam, pr):
    return next((c['split'] for c in exam['cases'] if c['pr'] == pr), None)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    s = p.add_subparsers(dest='cmd', required=True)
    h = s.add_parser('history', help='past code owner findings on the engine areas a list of changed files touches')
    h.add_argument('--files', required=True, help='file with one changed path per line, or - for stdin')
    h.add_argument('--exclude', default='', help='comma-separated PR numbers to leave out')
    h.add_argument('--exclude-exam', action='store_true', help='leave out every PR in the exam')
    h.add_argument('--limit', type=int, default=20)
    c = s.add_parser('collect', help='engine PRs the code owner reviewed since a date, not yet in the history or exam')
    c.add_argument('--since', help='YYYY-MM-DD; defaults to the exam mark')
    k = s.add_parser('score', help='table of a judged exam run')
    k.add_argument('judged', help='JSON list of {pr, marks: {"new.1": [yes|partial|no per blocking finding], ...}, verdicts: {"new.1": verdict, ...}}')
    b = s.add_parser('baseline', help='plan an exam run, reusing the current rules results when the rules on main have not changed')
    b.add_argument('--save', help='judged.json of a run: store the held-out reviews of one variant as the baseline')
    b.add_argument('--model', required=True, help='the reviewer model; stored results are reused only for the same model')
    b.add_argument('--variant', default='main', help='variant to store: main, or new when the proposal is committed')
    b.add_argument('--ref', default='origin/main', help='commit whose guidelines those results were measured with, e.g. HEAD for a proposal')
    b.add_argument('--held-out', type=int, default=25, help='held-out cases to include, newest first')
    b.add_argument('--areas', help='comma-separated engine areas the change is about; keeps the held-out cases that touch them')
    b.add_argument('--min-held-out', type=int, default=10, help='with --areas, fill up to this many held-out cases with the newest others')
    b.add_argument('--approved', type=int, default=5, help='approved cases to include, newest first')
    b.add_argument('--quick', action='store_true', help='one review per variant instead of two')
    b.add_argument('--step', type=int, choices=(1, 2), default=1, help='1: random held-out cases the current rules still miss a duplicate in; 2: the rest and the approved ones')
    b.add_argument('--seed', type=int, help='picks step 1; give step 2 the seed step 1 printed')
    a = p.parse_args()
    {'history': cmd_history, 'collect': cmd_collect, 'score': cmd_score, 'baseline': cmd_baseline}[a.cmd](a)


if __name__ == '__main__':
    main()
