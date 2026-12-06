from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
HEAD = "a" * 40
GIT = """#!/usr/bin/env bash
case "$1" in
  remote) echo https://example.invalid/fixture/repo.git ;;
  rev-parse)
    case "${2:-}" in
      HEAD) printf '%s\\n' "$GATE_TEST_HEAD" ;;
      --show-toplevel) pwd ;;
      *) printf '%s\\n' "${GATE_TEST_BRANCH_SHA:-$GATE_TEST_HEAD}" ;;
    esac ;;
  ls-remote) printf '%s\\n' "${GATE_TEST_REMOTE_SHA:-$GATE_TEST_HEAD}" ;;
  diff) echo Cargo.toml ;;
  fetch) exit 0 ;;
  *) exit 91 ;;
esac
"""
CURL = """import fcntl, json, os, pathlib, sys, time
fixture = pathlib.Path(os.environ['GATE_TEST_FIXTURE'])
data = json.loads(fixture.read_text())
active_file = os.environ.get('GATE_TEST_ACTIVE_FILE')
if active_file:
    state = pathlib.Path(active_file)
    with state.open('r+') as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        current, maximum = map(int, (stream.read() or '0 0').split())
        current += 1
        stream.seek(0)
        stream.truncate()
        stream.write(f'{current} {max(current, maximum)}')
        stream.flush()
        fcntl.flock(stream, fcntl.LOCK_UN)
    time.sleep(float(os.environ.get('GATE_TEST_CURL_DELAY', '0')))
    with state.open('r+') as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        current, maximum = map(int, stream.read().split())
        stream.seek(0)
        stream.truncate()
        stream.write(f'{current - 1} {maximum}')
        stream.flush()
        fcntl.flock(stream, fcntl.LOCK_UN)
if any('fixture-token' in arg for arg in sys.argv):
    raise SystemExit('gate token passed in curl arguments')
config = pathlib.Path(sys.argv[sys.argv.index('--config') + 1]).read_text()
if 'header = "Authorization: token fixture-token"' not in config:
    raise SystemExit('gate authorization header missing from curl config')
url = sys.argv[-1]
if '/actions/runs?page=1&limit=50' in url and os.environ.get('GATE_TEST_SUMMARY_ERROR') == '1':
    raise SystemExit(22)
if '/actions/runs/' in url and url.endswith('/jobs') and os.environ.get('GATE_TEST_JOBS_ERROR') == '1':
    raise SystemExit(22)
if url.endswith('/cancel'):
    with open(os.environ['GATE_TEST_CANCEL_FILE'], 'a') as stream:
        stream.write(url + '\\n')
    raise SystemExit(0)
if 'actions/runs?status=' in url:
    state = url.split('status=', 1)[1].split('&', 1)[0]
    print(json.dumps({'workflow_runs': [run for run in data.get('stale_runs', []) if run['status'] == state]}))
    raise SystemExit(0)
if '/actions/workflows/ci.yml/dispatches' in url:
    payload = json.loads(sys.argv[sys.argv.index('--data-binary') + 1])
    pathlib.Path(os.environ['GATE_TEST_DISPATCH_FILE']).write_text(json.dumps(payload))
    data['run'] = dict(data['run'], id=data['run']['id'] + 1, index_in_repo=data['run']['index_in_repo'] + 1)
    data.pop('main_push_runs', None)
    fixture.write_text(json.dumps(data))
    print('{}')
    raise SystemExit(0)
if '/actions/jobs/' in sys.argv[-1] and '/logs' in sys.argv[-1]:
    job_id = int(sys.argv[-1].split('/actions/jobs/', 1)[1].split('/', 1)[0])
    job = next(job for job in data['tasks'] if job.get('id') == job_id)
    if job.get('status') != 'failure':
        raise SystemExit('job logs requested for nonfailure job')
    print(data['logs'])
elif '/actions/runs/' in sys.argv[-1] and '/jobs' in sys.argv[-1]:
    print(json.dumps(data['tasks']))
else:
    if 'limit=1' in url:
        run = data['run']
    elif 'main_push_runs' in data:
        state = fixture.with_suffix('.main-polls')
        polls = int(state.read_text()) if state.exists() else 0
        state.write_text(str(polls + 1))
        run = data['main_push_runs']
        if polls > 0:
            run = [dict(item, status='success') if item.get('status') == 'running' else item for item in run]
        print(json.dumps({'workflow_runs': run}))
        raise SystemExit(0)
    else:
        state = fixture.with_suffix('.polls')
        polls = int(state.read_text()) if state.exists() else 0
        state.write_text(str(polls + 1))
        status = data.get('terminal_status')
        if status is None:
            status = data.get('initial_status', 'failure') if polls == 0 else 'success'
        run = dict(data['run'], status=status)
    print(json.dumps({'workflow_runs': [run]}))
"""
GH = """import json, os, sys
with open(os.environ['GATE_TEST_GH_FILE'], 'a') as stream:
    stream.write(json.dumps(sys.argv[1:]) + '\\n')
if sys.argv[1:3] == ['auth', 'status']:
    raise SystemExit(int(os.environ.get('GATE_TEST_GH_AUTH', '0')))
if sys.argv[1:2] == ['api']:
    raise SystemExit(int(os.environ.get('GATE_TEST_GH_API', '0')))
raise SystemExit(92)
"""


def gate(tasks, initial_status='failure', dispatch_capture=None, target='subject', remote_sha=None,
         timeout_minutes='1', main_push_runs=None, stale_runs=None, cancel_capture=None,
         terminal_status=None, gh_calls=None, gh_env=None, branch_sha=None, summary_error=False, jobs_error=False):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        tools = root / 'bin'
        tools.mkdir()
        for name, source in [('git', GIT), ('curl', f'#!{sys.executable}\n' + CURL), ('sleep', '#!/bin/sh\nexit 0\n'),
                             ('gh', f'#!{sys.executable}\n' + GH)]:
            path = tools / name
            path.write_text(source)
            path.chmod(0o755)
        fixture = root / 'fixture.json'
        data = {'run': {'id': 928, 'index_in_repo': 927, 'commit_sha': HEAD, 'workflow_id': 'ci.yml'},
                'initial_status': initial_status, 'tasks': tasks, 'logs': 'compile failed: fixture error'}
        if terminal_status is not None:
            data['terminal_status'] = terminal_status
        if main_push_runs is not None:
            data['main_push_runs'] = main_push_runs
        if stale_runs is not None:
            data['stale_runs'] = stale_runs
        fixture.write_text(json.dumps(data))
        token = root / 'token'
        token.write_text('fixture-token')
        env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ['PATH'],
                   GATE_TEST_HEAD=HEAD, GATE_TEST_FIXTURE=str(fixture), FORGEJO_TOKEN_FILE=str(token),
                   GATE_TEST_DISPATCH_FILE=str(root / 'dispatch.json'),
                   GATE_TEST_CANCEL_FILE=str(root / 'cancelled.txt'),
                   FORGEJO_GATE_LOCK=str(root / 'gate.lock'), FORGEJO_GATE_LOCK_DIR=str(root / 'locks'),
                   FORGEJO_GATE_TIMEOUT_MINUTES=timeout_minutes, FORGEJO_GATE_GITHUB_REPO='cozyGarage/BookiE',
                   GATE_TEST_GH_FILE=str(root / 'gh.jsonl'))
        env.update(gh_env or {})
        if branch_sha is not None:
            env['GATE_TEST_BRANCH_SHA'] = branch_sha
        if summary_error:
            env['GATE_TEST_SUMMARY_ERROR'] = '1'
        if jobs_error:
            env['GATE_TEST_JOBS_ERROR'] = '1'
        if remote_sha is not None:
            env['GATE_TEST_REMOTE_SHA'] = remote_sha
        result = subprocess.run(['bash', str(ROOT / 'scripts/forgejo-gate.sh'), 'subject', target],
                                cwd=root, env=env, capture_output=True, text=True, timeout=10)
        if dispatch_capture is not None and (root / 'dispatch.json').exists():
            dispatch_capture.update(json.loads((root / 'dispatch.json').read_text()))
        if dispatch_capture is not None:
            dispatch_capture['dispatched'] = (root / 'dispatch.json').exists()
        if cancel_capture is not None and (root / 'cancelled.txt').exists():
            cancel_capture.extend((root / 'cancelled.txt').read_text().split())
        if gh_calls is not None and (root / 'gh.jsonl').exists():
            gh_calls.extend(json.loads(line) for line in (root / 'gh.jsonl').read_text().splitlines())
        return result


class ForgejoGateTests(unittest.TestCase):
    def test_failed_run_waits_for_the_final_regression_gate(self):
        result = gate([
            {'id': 101, 'status': 'failure', 'name': 'driver'},
            {'id': 103, 'status': 'running', 'name': 'unit'},
            {'id': 102, 'status': 'blocked', 'name': 'Forgejo regression gate'},
        ])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('passed for ' + HEAD, result.stdout)

    def test_terminal_failure_with_blocked_regression_gate_releases_the_slot(self):
        result = gate([
            {'id': 101, 'status': 'failure', 'name': 'driver'},
            {'id': 102, 'status': 'blocked', 'name': 'Forgejo regression gate'},
        ], terminal_status='failure')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('failure driver (job 101)', result.stdout)

    def test_docs_only_gate_uses_the_forgejo_main_branch(self):
        script = (ROOT / "scripts/forgejo-gate.sh").read_text()
        self.assertIn('git fetch --quiet "$remote" main', script)
        self.assertIn('git diff --name-only "$remote/main...$sha"', script)
        self.assertNotIn('"$remote" linux', script)

    def test_run_list_requests_use_first_page(self):
        script = (ROOT / "scripts/forgejo-gate.sh").read_text()
        self.assertIn('"$api/actions/runs?page=1&limit=1"', script)
        self.assertIn('"$api/actions/runs?page=1&limit=50"', script)

    def test_gate_dispatches_a_fresh_run_for_the_exact_revision(self):
        dispatch = {}
        result = gate([], initial_status='success', dispatch_capture=dispatch)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(dispatch, {'ref': 'subject', 'inputs': {'ref': HEAD}, 'dispatched': True})
        self.assertIn('passed for ' + HEAD, result.stdout)
        self.assertIn('https://example.invalid/fixture/repo/actions/runs/928', result.stdout)

    def test_gate_refuses_a_local_ref_that_does_not_match_checkout_head(self):
        dispatch = {}
        result = gate([], initial_status='success', dispatch_capture=dispatch, branch_sha='b' * 40)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('checkout HEAD', result.stderr)
        self.assertFalse(dispatch['dispatched'])

    def test_run_status_api_error_reports_unknown_instead_of_waiting_for_a_false_verdict(self):
        result = gate([], timeout_minutes='0', summary_error=True)
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn('Forgejo verdict unknown', result.stderr)
        self.assertNotIn('JSONDecodeError', result.stderr)

    def test_job_status_api_error_reports_unknown_for_the_run(self):
        result = gate([{'id': 101, 'status': 'failure', 'name': 'driver'}],
                      terminal_status='failure', jobs_error=True)
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn('Forgejo verdict unknown', result.stderr)
        self.assertIn('run 928 (API id 929)', result.stderr)
        self.assertNotIn('JSONDecodeError', result.stderr)

    def test_validation_docs_warn_about_shared_gate_refs_and_piped_exit_status(self):
        docs = (ROOT / 'docs/validation-playbook.md').read_text()
        self.assertIn('one gating owner', docs)
        self.assertIn('Do not pipe', docs)
        self.assertIn('always starts a full run', docs)
        self.assertNotIn('reuses an exact-revision push run', docs)

    def test_gate_cancels_earlier_runs_of_the_same_branch_only(self):
        def run(run_id, branch, sha, state):
            return {'id': run_id, 'prettyref': branch, 'commit_sha': sha, 'workflow_id': 'ci.yml', 'status': state}
        cancelled = []
        result = gate([], initial_status='success', cancel_capture=cancelled, stale_runs=[
            run(700, 'subject', 'b' * 40, 'running'),
            run(701, 'subject', 'c' * 40, 'waiting'),
            run(702, 'other-branch', 'b' * 40, 'running'),
            run(703, 'subject', HEAD, 'running'),
        ])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual([url.rsplit('/', 2)[-2] for url in cancelled], ['700', '701'])
        self.assertIn('cancelled the superseded gate run (API id 700) on subject', result.stdout)

    def test_gate_never_cancels_runs_for_forgejo_main(self):
        cancelled = []
        gate([], target='main', remote_sha=HEAD, cancel_capture=cancelled, stale_runs=[
            {'id': 700, 'prettyref': 'main', 'commit_sha': 'b' * 40, 'workflow_id': 'ci.yml', 'status': 'running'}])
        self.assertEqual(cancelled, [])

    def test_gate_without_earlier_runs_cancels_nothing_and_still_dispatches(self):
        cancelled, dispatch = [], {}
        result = gate([], initial_status='success', cancel_capture=cancelled, dispatch_capture=dispatch)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(cancelled, [])
        self.assertTrue(dispatch['dispatched'])

    def test_gate_refuses_to_move_forgejo_main(self):
        result = gate([], target='main', remote_sha='b' * 40)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('refusing to update protected Forgejo main', result.stderr)

    def test_main_gate_dispatches_a_full_run_even_if_the_push_run_succeeded(self):
        run = {'id': 928, 'index_in_repo': 927, 'commit_sha': HEAD, 'workflow_id': 'ci.yml',
               'prettyref': 'main', 'event': 'push', 'status': 'success'}
        dispatch = {}
        result = gate([], initial_status='success', dispatch_capture=dispatch, target='main', remote_sha=HEAD,
                      main_push_runs=[run])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(dispatch, {'ref': 'main', 'inputs': {'ref': HEAD}, 'dispatched': True})
        self.assertNotIn('reusing Forgejo main push run', result.stdout)

    def test_main_gate_dispatches_when_no_push_run_appears(self):
        dispatch = {}
        result = gate([], initial_status='success', dispatch_capture=dispatch, target='main', remote_sha=HEAD,
                      main_push_runs=[])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(dispatch, {'ref': 'main', 'inputs': {'ref': HEAD}, 'dispatched': True})

    def test_a_matching_retry_waits_when_api_id_differs_from_run_number(self):
        result = gate([{'run_number': 927, 'head_sha': HEAD, 'status': 'running', 'name': 'widgets'}])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('928', result.stdout)
        self.assertIn('929', result.stdout)

    def test_timed_out_gate_keeps_its_slot_until_the_remote_run_finishes(self):
        result = gate([], initial_status='running', timeout_minutes='0')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('keeping the gate slot until Forgejo reports a terminal status', result.stderr)
        self.assertIn('passed for ' + HEAD, result.stdout)

    def test_failure_reporting_uses_jobs_for_the_failed_run(self):
        result = gate([
            {'id': 101, 'status': 'failure', 'name': 'expected-job'},
            {'id': 102, 'status': 'cancelled', 'name': 'cancelled-job'},
            {'status': 'blocked', 'name': 'downstream-job'},
            {'status': 'success', 'name': 'passed-job'},
        ])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('expected-job', result.stdout)
        self.assertIn('cancelled-job', result.stdout)
        self.assertNotIn('job logs requested for nonfailure job', result.stdout + result.stderr)
        self.assertIn('compile failed: fixture error', result.stdout)
        self.assertNotIn('downstream-job', result.stdout)
        self.assertNotIn('passed-job', result.stdout)

    def test_failed_run_does_not_wait_for_jobs_with_failed_needs(self):
        result = gate([
            {'id': 101, 'status': 'failure', 'name': 'guards'},
            {'id': 102, 'status': 'skipped', 'name': 'test-build'},
            {'id': 103, 'status': 'waiting', 'name': 'driver (1)', 'needs': ['guards', 'test-build']},
        ])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('failure guards', result.stdout)
        self.assertNotIn('driver (1)', result.stdout)

    def test_cancelled_jobs_are_reported_without_fetching_logs(self):
        result = gate([{'id': 101, 'status': 'cancelled', 'name': 'cancelled-job'}], initial_status='cancelled')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('cancelled cancelled-job (job 101)', result.stdout)
        self.assertNotIn('job logs requested for nonfailure job', result.stdout + result.stderr)

    def test_a_passed_gate_posts_a_success_status_for_the_exact_revision_to_github(self):
        calls = []
        result = gate([], initial_status='success', gh_calls=calls)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        post = next(call for call in calls if call[0] == 'api')
        self.assertIn(f'repos/cozyGarage/BookiE/statuses/{HEAD}', post)
        self.assertIn('state=success', post)
        self.assertIn('context=Forgejo regression gate', post)
        self.assertIn('target_url=https://example.invalid/fixture/repo/actions/runs/928', post)

    def test_a_failed_gate_posts_a_failure_status_to_github(self):
        calls = []
        result = gate([{'id': 101, 'status': 'failure', 'name': 'driver'}], terminal_status='failure',
                      gh_calls=calls)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        post = next(call for call in calls if call[0] == 'api')
        self.assertIn('state=failure', post)
        self.assertIn('context=Forgejo regression gate', post)

    def test_github_status_problems_never_change_the_gate_result(self):
        for name, gh_env in {'signed out': {'GATE_TEST_GH_AUTH': '1'}, 'post fails': {'GATE_TEST_GH_API': '1'}}.items():
            with self.subTest(name):
                calls = []
                result = gate([], initial_status='success', gh_calls=calls, gh_env=gh_env)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn('passed for ' + HEAD, result.stdout)
                self.assertIn('warning:', result.stderr)
                if name == 'signed out':
                    self.assertFalse(any(call[0] == 'api' for call in calls))

    def test_an_empty_github_repository_disables_status_posting(self):
        calls = []
        result = gate([], initial_status='success', gh_calls=calls, gh_env={'FORGEJO_GATE_GITHUB_REPO': ''})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(calls, [])

    def test_at_most_two_gates_run_at_once_on_this_host(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            active = root / 'active'
            active.write_text('0 0')
            lock_dir = root / 'locks'
            processes = []
            for index in range(3):
                run_root = root / str(index)
                tools = run_root / 'bin'
                tools.mkdir(parents=True)
                for name, source in [('git', GIT), ('curl', f'#!{sys.executable}\n' + CURL), ('sleep', '#!/bin/sh\nexit 0\n')]:
                    path = tools / name
                    path.write_text(source)
                    path.chmod(0o755)
                fixture = run_root / 'fixture.json'
                fixture.write_text(json.dumps({'run': {'id': 928, 'index_in_repo': 927, 'commit_sha': HEAD, 'workflow_id': 'ci.yml'}, 'initial_status': 'success', 'tasks': [], 'logs': ''}))
                token = run_root / 'token'
                token.write_text('fixture-token')
                env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ['PATH'],
                           GATE_TEST_HEAD=HEAD, GATE_TEST_FIXTURE=str(fixture), FORGEJO_TOKEN_FILE=str(token),
                           GATE_TEST_DISPATCH_FILE=str(run_root / 'dispatch.json'),
                           FORGEJO_GATE_LOCK=str(run_root / 'gate.lock'), FORGEJO_GATE_LOCK_DIR=str(lock_dir),
                           FORGEJO_GATE_TIMEOUT_MINUTES='1', FORGEJO_GATE_GITHUB_REPO='', GATE_TEST_ACTIVE_FILE=str(active), GATE_TEST_CURL_DELAY='0.2')
                processes.append(subprocess.Popen(['bash', str(ROOT / 'scripts/forgejo-gate.sh'), 'subject'],
                                                  cwd=run_root, env=env, stdout=subprocess.PIPE,
                                                  stderr=subprocess.PIPE, text=True))
            for process in processes:
                stdout, stderr = process.communicate(timeout=10)
                self.assertEqual(process.returncode, 0, stdout + stderr)
            self.assertEqual(active.read_text().split()[1], '2')

    def test_waiting_gate_uses_slot_one_when_only_slot_two_stays_busy(self):
        import fcntl

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            run_root = root / 'run'
            tools = run_root / 'bin'
            tools.mkdir(parents=True)
            for name, source in [('git', GIT), ('curl', f'#!{sys.executable}\n' + CURL), ('sleep', '#!/bin/sh\nexit 0\n')]:
                path = tools / name
                path.write_text(source)
                path.chmod(0o755)
            fixture = run_root / 'fixture.json'
            fixture.write_text(json.dumps({
                'run': {'id': 928, 'index_in_repo': 927, 'commit_sha': HEAD, 'workflow_id': 'ci.yml'},
                'initial_status': 'success', 'tasks': [], 'logs': '',
            }))
            token = run_root / 'token'
            token.write_text('fixture-token')
            lock_dir = root / 'locks'
            lock_dir.mkdir()
            held = []
            for slot in (1, 2):
                handle = (lock_dir / f'slot-{slot}.lock').open('w')
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                held.append(handle)
            env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ['PATH'],
                       GATE_TEST_HEAD=HEAD, GATE_TEST_FIXTURE=str(fixture), FORGEJO_TOKEN_FILE=str(token),
                       GATE_TEST_DISPATCH_FILE=str(run_root / 'dispatch.json'),
                       FORGEJO_GATE_LOCK=str(run_root / 'gate.lock'), FORGEJO_GATE_LOCK_DIR=str(lock_dir),
                       FORGEJO_GATE_TIMEOUT_MINUTES='1', FORGEJO_GATE_GITHUB_REPO='')
            process = subprocess.Popen(
                ['bash', str(ROOT / 'scripts/forgejo-gate.sh'), 'subject'],
                cwd=run_root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            try:
                self.assertIn('two Forgejo gates are already running', process.stdout.readline())
                fcntl.flock(held[0], fcntl.LOCK_UN)
                try:
                    process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    fcntl.flock(held[1], fcntl.LOCK_UN)
                    stdout, stderr = process.communicate(timeout=5)
                    self.fail(f'gate did not take free slot 1 while slot 2 stayed busy:\n{stdout}\n{stderr}')
                stdout, stderr = process.communicate()
                self.assertEqual(process.returncode, 0, stdout + stderr)
                self.assertIn('passed', stdout)
            finally:
                if process.poll() is None:
                    fcntl.flock(held[1], fcntl.LOCK_UN)
                    process.communicate(timeout=5)
                for handle in held:
                    fcntl.flock(handle, fcntl.LOCK_UN)
                    handle.close()


if __name__ == '__main__':
    unittest.main()
