// Shared isolated Chrome lifecycle; callers own their CDP transport and signal handlers.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";

export function findChrome() {
  const env = process.env.CHROME_PATH;
  if (env && existsSync(env)) return env;
  const candidates = {
    darwin: [
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
      "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ],
    win32: [
      `${process.env["PROGRAMFILES"]}\\Google\\Chrome\\Application\\chrome.exe`,
      `${process.env["PROGRAMFILES(X86)"]}\\Google\\Chrome\\Application\\chrome.exe`,
      `${process.env["LOCALAPPDATA"]}\\Google\\Chrome\\Application\\chrome.exe`,
      `${process.env["PROGRAMFILES(X86)"]}\\Microsoft\\Edge\\Application\\msedge.exe`,
      `${process.env["PROGRAMFILES"]}\\Microsoft\\Edge\\Application\\msedge.exe`,
    ],
  }[process.platform];
  for (const c of candidates || []) if (c && existsSync(c)) return c;
  for (const name of ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge"]) {
    const r = spawnSync(process.platform === "win32" ? "where.exe" : "which", [name], { encoding: "utf8" });
    if (r.status === 0 && r.stdout.trim()) return r.stdout.trim().split(/\r?\n/)[0];
  }
  throw new Error("Could not find Chrome, Chromium or Edge; install one, or set the CHROME_PATH environment variable to its path.");
}

export function createChrome({ timeoutMs = ms => ms, prefix = "oil-browser-", label = "browser" } = {}) {
  const chromePath = findChrome();
  let profile, chrome, handedOff;
  // The process we launch is not always the real browser: some versions hand the browser to another process and exit.
  // So on close, let the browser exit by itself first, then find any surviving process by this run's temp directory name.
  function closeBrowser(ws) {
    return new Promise((ok) => {
      const socket = ws, timer = setTimeout(() => ok(false), 3000);
      socket.onerror = null; socket.onclose = () => { clearTimeout(timer); ok(true); };
      try { socket.send(JSON.stringify({ id: 2147483647, method: "Browser.close" })); } catch { clearTimeout(timer); ok(false); }
    });
  }
  function profileProcesses() {
    const name = basename(profile);
    if (process.platform === "win32") {
      const script = `Get-CimInstance Win32_Process | Where-Object { $_.ProcessId -ne $PID -and $_.CommandLine -and $_.CommandLine.Contains('${name}') } | ForEach-Object { $_.ProcessId }`;
      const r = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], { encoding: "utf8", timeout: 20000, windowsHide: true });
      return (r.stdout || "").split(/\s+/).map(Number).filter((pid) => pid && pid !== process.pid);
    }
    const r = spawnSync("ps", ["-axww", "-o", "pid=,command="], { encoding: "utf8", timeout: 10000 });
    return (r.stdout || "").split("\n").filter((line) => line.includes(name)).map((line) => Number(line.trim().split(/\s+/)[0])).filter((pid) => pid && pid !== process.pid);
  }
  function killProfileProcesses() {
    // Scan twice: child processes that appear after the first pass must be killed too.
    for (let pass = 0; pass < 2; pass++) {
      const pids = profileProcesses(); if (!pids.length) return;
      for (const pid of pids) { try { process.kill(pid, "SIGKILL"); } catch {} }
    }
  }
  function removeProfile(closed) {
    if (!profile) return;
    const remove = (maxRetries) => rmSync(profile, { recursive: true, force: true, maxRetries, retryDelay: 100 });
    try {
      // When the browser is not the process we launched, a dropped connection does not mean it has exited and no exit event will arrive; clean up directly by directory name.
      if (!closed || handedOff) killProfileProcesses();
      try { remove(5); } catch { killProfileProcesses(); remove(10); }
    } catch (error) { console.error(`${label}: could not delete the temp directory (${error.code || error.message}); you can delete it manually later: ${profile}`); }
    profile = undefined;
  }
  async function stopChrome(ws) {
    const closed = ws?.readyState === WebSocket.OPEN ? await closeBrowser(ws) : false;
    if (chrome && chrome.exitCode === null && chrome.signalCode === null) await new Promise((ok) => {
      const timer = setTimeout(() => { chrome.kill("SIGKILL"); ok(); }, 3000);
      chrome.once("close", () => { clearTimeout(timer); ok(); }); chrome.kill();
    });
    removeProfile(closed);
  }
  async function launchChrome() {
    profile = mkdtempSync(join(tmpdir(), prefix)); handedOff = false;
    chrome = spawn(chromePath, ["--headless=new", "--enable-unsafe-swiftshader", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run",
      "--no-default-browser-check", "--use-mock-keychain", "--password-store=basic", "--hide-scrollbars", "--mute-audio", "--disable-extensions", "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
    const portFile = join(profile, "DevToolsActivePort");
    const fromPortFile = () => {
      try {
        const [port, path] = readFileSync(portFile, "utf8").split("\n").map((line) => line.trim());
        return /^\d+$/.test(port) && path?.startsWith("/devtools/browser/") ? `ws://127.0.0.1:${port}${path}` : null;
      } catch { return null; }
    };
    return new Promise((ok, no) => {
      let buf = "", exited;
      const timer = setTimeout(() => finish(new Error("timeout")), timeoutMs(45000));
      const poll = setInterval(() => { const url = fromPortFile(); if (url) finish(null, url); }, 100);
      const onData = (d) => { buf += d; const m = buf.match(/DevTools listening on (ws:\/\/\S+)/); if (m) finish(null, m[1]); };
      const onError = (e) => finish(e);
      // The browser may have been handed to another process and the port file appears later, so do not fail immediately.
      const onExit = () => { handedOff = true; exited = setTimeout(() => finish(new Error("The browser exited early")), timeoutMs(10000)); };
      function finish(error, url) {
        clearTimeout(timer); clearTimeout(exited); clearInterval(poll);
        chrome.stderr.off("data", onData); chrome.off("error", onError); chrome.off("exit", onExit);
        error ? no(error) : ok(url);
      }
      chrome.stderr.on("data", onData); chrome.once("error", onError); chrome.once("exit", onExit);
    });
  }
  return {
    launch: launchChrome,
    stop: stopChrome,
    tempFile(name) { return join(profile, name); },
    dispose() {
      try { chrome?.kill(); } catch {}
      removeProfile(false);
    },
  };
}
