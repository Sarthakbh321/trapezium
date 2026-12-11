import sys
from collections.abc import Iterator
from pathlib import Path

import pytest
import trapezium
from trapezium import ConfigError, DirEntry, FileInfo, Sandbox, SandboxError, SandboxOptions

# OS lockdown is required where it exists (Linux); elsewhere the tests accept a plain process.
HOST: SandboxOptions = (
    {"deterministic": True}
    if sys.platform == "linux"
    else {"deterministic": True, "isolation": {"minimum": "process"}}
)
HAVE_PYTHON = (
    Path(trapezium.__file__).parent / "runtime" / "pyodide" / "pyodide.asm.wasm"
).exists()


@pytest.fixture(scope="module")
def sb() -> Iterator[Sandbox]:
    with Sandbox(**HOST) as sandbox:
        yield sandbox


def test_files_go_in_and_out(sb: Sandbox) -> None:
    sb.fs.write("data/in.txt", "hello")
    sb.fs.write("/workspace/data/raw.bin", b"\x00\xff")
    assert sb.fs.read_text("/workspace/data/in.txt") == "hello"
    assert sb.fs.read("data/raw.bin") == b"\x00\xff"
    assert sb.fs.list("data") == [
        DirEntry(name="in.txt", kind="file", size=5),
        DirEntry(name="raw.bin", kind="file", size=2),
    ]
    assert sb.fs.stat("data/in.txt") == FileInfo(kind="file", size=5, modified_ms=946_684_800_000)
    sb.fs.mkdir("out/deep")
    sb.fs.rename("data/in.txt", "out/deep/in.txt")
    assert not sb.fs.exists("data/in.txt")
    sb.fs.remove("out", recursive=True)
    assert [e.name for e in sb.fs.list()] == ["data"]


def test_errors_have_a_code_and_path(sb: Sandbox) -> None:
    with pytest.raises(SandboxError) as info:
        sb.fs.read("missing.txt")
    assert info.value.code == "not_found"
    assert info.value.path == "/workspace/missing.txt"


def test_javascript_and_typescript_run_as_modules(sb: Sandbox) -> None:
    sb.fs.write("lib.mjs", "export const n = 41;")
    js = sb.run_js(
        'import { n } from "./lib.mjs";\nimport { writeFileSync } from "node:fs";\n'
        'writeFileSync("n.txt", String(n + 1));\nconsole.log("ok");'
    )
    assert (js.stdout, js.exit_code) == ("ok\n", 0)
    assert sb.fs.read_text("n.txt") == "42"
    ts = sb.run_ts("const xs: number[] = [1, 2, 3];\nconsole.log(xs.length);")
    assert (ts.stdout, ts.stderr, ts.exit_code) == ("3\n", "", 0)
    assert ts.duration_ms >= 0


def test_guest_errors_are_exit_codes(sb: Sandbox) -> None:
    r = sb.run_js("throw new Error('boom')")
    assert r.exit_code == 1
    assert "boom" in r.stderr


def test_shell_scripts_share_the_files_and_keep_their_session(sb: Sandbox) -> None:
    sb.fs.write("logs/app.log", "x ERROR a\nx INFO b\nx ERROR c\n")
    r = sb.shell("mkdir -p out && grep -c ERROR logs/app.log > out/n.txt && cd out && export N=1")
    assert (r.stdout, r.stderr, r.exit_code) == ("", "", 0)
    assert sb.fs.read_text("out/n.txt") == "2\n"
    r = sb.shell("pwd; echo $N; cat n.txt; false")
    assert (r.stdout, r.exit_code) == ("/workspace/out\n1\n2\n", 1)
    sb.shell("cd /workspace")


@pytest.mark.skipif(not HAVE_PYTHON, reason="run `pnpm pyodide:fetch`, then `pnpm build:native`")
def test_python_keeps_state_between_runs(sb: Sandbox) -> None:
    sb.fs.write("nums.txt", "1\n2\n3\n")
    assert sb.run_python("total = sum(int(x) for x in open('nums.txt'))").exit_code == 0
    r = sb.run_python("print(total)\nopen('total.txt', 'w').write(str(total))")
    assert (r.stdout, r.exit_code) == ("6\n", 0)
    assert sb.fs.read_text("total.txt") == "6"
    assert sb.run_python("import sys\nsys.exit(4)").exit_code == 4


def test_info(sb: Sandbox) -> None:
    info = sb.info()
    assert info["config"]["deterministic"] is True
    assert isinstance(info["lockdown"]["platform"], str)


def test_bad_options_raise_config_error() -> None:
    with pytest.raises(ConfigError) as info:
        Sandbox(limits={"timeout": 1})  # pyright: ignore[reportArgumentType]
    assert (info.value.code, info.value.path) == ("unknown_key", "limits.timeout")


def test_options_it_cannot_honour_yet() -> None:
    with pytest.raises(SandboxError) as info:
        Sandbox(**{**HOST, "runtimes": {"python": {"preload": ["numpy"]}}})
    assert (info.value.code, info.value.path) == ("unsupported_option", "runtimes.python.preload")


def test_requests_off_the_allowlist_are_refused() -> None:
    # Refused by the host's policy before anything is sent, so this needs no network.
    sb = Sandbox(**{**HOST, "network": {"mode": "allowlist", "allow": ["api.example.com:443"]}})
    r = sb.run_js(
        "try { await fetch('https://evil.example.net/') }"
        " catch (e) { console.log(e.message, e.cause.message) }"
    )
    assert r.stdout.startswith("fetch failed evil.example.net:443 isn't in network.allow"), r.stderr
    assert "(network_denied)" in r.stdout
    r = sb.shell("curl -s https://evil.example.net/")
    assert r.exit_code != 0
    assert "network_denied" in r.stderr


def test_installs_off_and_calls_after_close() -> None:
    sb = Sandbox(**{**HOST, "packages": {"install": False}})
    with pytest.raises(SandboxError) as info:
        sb.install(npm=["zod"])
    assert info.value.code == "install_disabled"
    sb.close()
    sb.close()
    with pytest.raises(SandboxError) as info:
        sb.fs.exists("x")
    assert info.value.code == "closed"


def test_memory_past_the_limit_is_a_memory_limit_error() -> None:
    options: SandboxOptions = {**HOST, "limits": {"memory_mb": 256}}
    with Sandbox(**options) as sb:
        sb.fs.write("kept.txt", "still here")
        with pytest.raises(SandboxError) as info:
            sb.run_js("const keep = []; for (;;) keep.push(new Array(100000).fill({ x: 1 }));")
        assert info.value.code == "memory_limit"
        # A fresh worker over the same files.
        out = sb.run_js(
            'import { readFileSync } from "node:fs"; console.log(readFileSync("kept.txt", "utf8"));'
        )
        assert out.stdout == "still here\n"


def test_a_network_handler_answers_the_guest_in_place_of_the_network() -> None:
    from trapezium import HttpRequest, HttpResponse

    seen: list[HttpRequest] = []

    def handler(request: HttpRequest) -> HttpResponse:
        seen.append(request)
        if request.url == "https://api.example.com/v1/orders?status=open":
            return HttpResponse(headers=[("content-type", "application/json")], body='{"n": 2}')
        if request.url == "https://api.example.com/echo":
            return HttpResponse(status=201, status_text="Created", body=request.body)
        raise LookupError(f"no recorded response for {request.url}")

    sb = Sandbox(
        **{**HOST, "network": {"mode": "allowlist", "allow": ["api.example.com:443"]}},
        network_handler=handler,
    )
    r = sb.run_js(
        "const r = await fetch('https://api.example.com/v1/orders?status=open');"
        "console.log(r.status, r.headers.get('content-type'), (await r.json()).n);"
        "const p = await fetch('https://api.example.com/echo', { method: 'POST', body: 'hi' });"
        "console.log(p.status, p.statusText, await p.text());"
        "for (const u of ['https://api.example.com/none', 'https://evil.example.net/']) {"
        "  try { await fetch(u) } catch (e) { console.log(e.cause.message) } }"
    )
    assert r.stdout.splitlines() == [
        "200 application/json 2",
        "201 Created hi",
        "the network handler raised LookupError: no recorded response for "
        "https://api.example.com/none",
        "evil.example.net:443 isn't in network.allow (network_denied)",
    ], r.stderr
    assert sb.shell("curl -s 'https://api.example.com/v1/orders?status=open'").stdout == '{"n": 2}'
    post = next(q for q in seen if q.url.endswith("/echo"))
    assert (post.method, post.body) == ("POST", b"hi")
    assert all("evil" not in q.url for q in seen), "refused requests never reach the handler"
