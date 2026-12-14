"""Check the Bevy CI event and dispatch an eligible build of a labelled PR to the benchmark workflow."""

import argparse
from http.client import HTTPException
import json
import os
from pathlib import Path
import re
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler, Request, build_opener


API_ROOT = 'https://api.github.com'
# This version returns workflow_run_id when GitHub accepts a dispatch.
API_VERSION = '2026-03-10'
CI_WORKFLOW = '.github/workflows/bevy-explorer-ci.yml'
BENCHMARK = '/repos/decentraland/performance-testing/actions/workflows/bevy-explorer-benchmark.yml/dispatches'
SHA = re.compile(r'[0-9a-f]{40}')
DECIMAL = re.compile(r'[1-9][0-9]*')
WEB_ARTIFACT = re.compile(r'bevy-explorer-web-[0-9a-f]{40}')
RETRY_HINT = 'Check the private workflow run list before retrying.'
# Temporary: every Explorer PR should be benchmarked, and the laptops cannot take that many builds
# yet, so a PR asks for it with this label. Bevy Explorer / CI optimizes the web build on the same
# label. Remove both conditions when the fleet has the capacity (benchmark.md).
LABEL = 'performance-suite'


class Skip(Exception):
    """The event no longer qualifies for a benchmark."""


class RequestError(Exception):
    """Safe API context for job logs and summaries."""


class RejectRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPENER = build_opener(RejectRedirects)


def api(path, body=None):
    method = 'POST' if body is not None else 'GET'
    url = f'{API_ROOT}{path}'
    token = os.environ.get('GH_TOKEN')
    if not token:
        raise RequestError(f'{method} {path} requires a GitHub token.')
    request = Request(url, method=method, data=json.dumps(body).encode() if body is not None else None,
                      headers={'Accept': 'application/vnd.github+json', 'Authorization': f'Bearer {token}',
                               'X-GitHub-Api-Version': API_VERSION, 'Content-Type': 'application/json'})
    ambiguous_response_hint = f' {RETRY_HINT}' if method == 'POST' else ''
    try:
        with OPENER.open(request, timeout=30) as response:
            return json.load(response)
    except HTTPError as error:
        error.close()
        hint = ambiguous_response_hint if error.code >= 500 else ''
        raise RequestError(f'{method} {path} returned HTTP {error.code}.{hint}') from None
    except (HTTPException, OSError, ValueError):
        raise RequestError(f'{method} {path} returned no readable response.{ambiguous_response_hint}') from None


def positive_int(value):
    return type(value) is int and value > 0


def run_identity(run, repo):
    """The identifiers common to the webhook and the current run API response."""
    if (run.get('path', '').partition('@')[0] != CI_WORKFLOW or run.get('event') != 'pull_request'
            or run.get('status') != 'completed' or run.get('conclusion') != 'success'):
        raise Skip('The source is not a successful Bevy Explorer / CI pull request run.')
    repository = run.get('repository') or {}
    head_repo = run.get('head_repository') or {}
    if (repository.get('full_name') != repo or head_repo.get('full_name') != repo
            or not positive_int(repository.get('id')) or head_repo.get('id') != repository['id']):
        raise Skip('The CI run is not for a pull request from this repository.')
    pulls = run.get('pull_requests') or []
    if len(pulls) != 1 or not positive_int(pulls[0].get('number')):
        raise Skip('The CI run does not identify exactly one pull request.')
    run_id, attempt, sha = run.get('id'), run.get('run_attempt'), run.get('head_sha', '')
    if not positive_int(run_id) or not positive_int(attempt) or not SHA.fullmatch(sha):
        raise Skip('The CI run lacks a valid run ID, attempt or head SHA.')
    return run_id, attempt, pulls[0]['number'], sha, repository['id']


def resolve(event, repo):
    if event.get('action') != 'completed' or not event.get('workflow_run'):
        raise Skip('A completed CI run is required.')
    identity = run_identity(event['workflow_run'], repo)
    run_id, attempt, number, sha, repository_id = identity
    run_path = f'/repos/{repo}/actions/runs/{run_id}'
    if run_identity(api(run_path), repo) != identity:
        raise Skip(f'CI run {run_id} no longer matches attempt {attempt} of the completion event.')

    listing = api(f'{run_path}/artifacts?per_page=100')
    artifacts = listing['artifacts']
    if listing['total_count'] != len(artifacts):
        raise RequestError(f'CI run {run_id} returned an incomplete artifact listing.')
    # The name uses the commit CI built, which for a PR may be GitHub's synthetic merge SHA.
    web = [row for row in artifacts if WEB_ARTIFACT.fullmatch(row['name']) and row['expired'] is False]
    if len(web) != 1:
        raise Skip(f'CI run {run_id} has {len(web)} unexpired web artifacts with the expected name. One is required.')
    artifact = web[0]
    origin = artifact.get('workflow_run') or {}
    if (not positive_int(artifact.get('id')) or origin.get('id') != run_id or origin.get('head_sha') != sha
            or origin.get('repository_id') != repository_id or origin.get('head_repository_id') != repository_id):
        raise Skip(f'CI run {run_id} returned a web artifact without matching source metadata.')
    # CI publishes this manifest only when changed Bevy web inputs selected this exact build.
    # Check its name in the source run's listing without downloading PR content.
    manifest = f"bevy-benchmark-input-{artifact['id']}"
    if not any(row['name'] == manifest and row['expired'] is False for row in artifacts):
        raise Skip(f'CI run {run_id} has no benchmark manifest for web artifact {artifact["id"]}.')

    pull = api(f'/repos/{repo}/pulls/{number}')
    head = pull['head']
    if (pull.get('number') != number or (head.get('repo') or {}).get('id') != repository_id
            or (pull['base'].get('repo') or {}).get('id') != repository_id):
        raise Skip(f'PR #{number} does not match the same-repository CI event.')
    if pull.get('state') != 'open':
        raise Skip(f'PR #{number} is no longer open.')
    if head.get('sha') != sha:
        raise Skip(f'PR #{number} has moved since CI run {run_id}.')
    # The labels the PR has now, not those of the CI event: removing the label stops a queued dispatch.
    if not any(isinstance(label, dict) and label.get('name') == LABEL for label in pull.get('labels') or []):
        raise Skip(f'PR #{number} does not have the {LABEL} label.')
    return {'pr': str(number), 'change_sha': sha, 'artifact_id': str(artifact['id'])}


def frozen_inputs():
    values = {key: os.environ.get(f'FROZEN_{key.upper()}', '') for key in ('pr', 'change_sha', 'artifact_id')}
    if not (DECIMAL.fullmatch(values['pr']) and SHA.fullmatch(values['change_sha'])
            and DECIMAL.fullmatch(values['artifact_id'])):
        raise RequestError('The dispatch inputs must include a PR number, full head SHA and web artifact ID.')
    return values


def note(message):
    print(message)
    if summary := os.environ.get('GITHUB_STEP_SUMMARY'):
        with Path(summary).open('a', encoding='utf-8') as file:
            print(message, file=file)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=('gate', 'revalidate', 'dispatch'))
    args = parser.parse_args(argv)
    try:
        if args.command == 'dispatch':
            frozen = frozen_inputs()
            response = api(BENCHMARK, {'ref': 'main', 'inputs': frozen})
            benchmark_id = response.get('workflow_run_id') if isinstance(response, dict) else None
            if not positive_int(benchmark_id):
                raise RequestError(f'GitHub did not return a benchmark run ID after the dispatch request. {RETRY_HINT}')
            url = f'https://github.com/decentraland/performance-testing/actions/runs/{benchmark_id}'
            note(f"Dispatched Bevy benchmark for PR #{frozen['pr']} at {frozen['change_sha']}. View the run at {url}")
        else:
            event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text(encoding='utf-8'))
            resolved = resolve(event, os.environ['GITHUB_REPOSITORY'])
            if args.command == 'revalidate' and resolved != frozen_inputs():
                raise Skip('The PR revision or web artifact has changed since the CI build was selected.')
            note(f"PR #{resolved['pr']} at {resolved['change_sha']} passed the checks with web artifact {resolved['artifact_id']}.")
            with Path(os.environ['GITHUB_OUTPUT']).open('a', encoding='utf-8') as output:
                for key, value in resolved.items():
                    print(f'{key}={value}', file=output)
    except Skip as error:
        if args.command == 'revalidate':
            print('::notice title=Benchmark dispatch skipped::The selected CI build is no longer eligible. See the job summary.')
        note(f'Skipped Bevy benchmark dispatch. {error}')
    except (RequestError, AttributeError, KeyError, OSError, TypeError, ValueError) as error:
        detail = str(error) if isinstance(error, RequestError) else 'Invalid or missing GitHub workflow data.'
        note(f'Bevy benchmark {args.command} failed. {detail}')
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
