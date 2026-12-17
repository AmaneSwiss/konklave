#!/usr/bin/env node
// Lets a program replace itself with a newer release, from a local server instead of GitHub.
// Builds two versions into target/update-test.  node tests/e2e_update.mjs

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { end, running, start } from "./client.mjs";

const windows = process.platform === "win32", ext = windows ? ".exe" : "";
const FILE = `konklave-${{ win32: "windows", darwin: "darwin" }[process.platform] ?? "linux"}-${{ x64: "amd64" }[process.arch] ?? process.arch}${ext}`;
const PORT = 18799, RELEASES = `http://127.0.0.1:${PORT}/konklave/releases`;

/** No word about another version. */
const QUIET = /^(?!.*0\.(8|9|10)\.0)/s;

const root = fileURLToPath(new URL("..", import.meta.url)), target = join(root, "target/update-test");
const build = (tag) => {
  execFileSync("cargo", ["build", "--quiet", "--locked", "--package", "konklave", "--target-dir", target],
    { cwd: root, stdio: "inherit", env: { ...process.env, KONKLAVE_VERSION: tag, KONKLAVE_RELEASES: RELEASES } });
  copyFileSync(join(target, `debug/konklave${ext}`), join(target, tag + ext));
  return readFileSync(join(target, tag + ext));
};
const old = build("0.9.0"), next = build("0.10.0");

const dir = mkdtempSync(join(tmpdir(), "konklave-update-"));
let asked = [], tag, files;
const offer = (name, program, sum = createHash("sha256").update(program).digest("hex")) => {
  [asked, tag, files] = [[], name, { SHA256SUMS: `${sum}  ${FILE}\n`, [FILE]: program }];
};
const server = createServer((req, res) => {
  const path = req.url.replace("/konklave/releases/", "");
  asked.push(path);
  if (path === "latest") return res.writeHead(302, { location: `${RELEASES}/tag/${tag}` }).end();
  // GitHub also redirects downloads to another server.
  if (path.startsWith(`download/${tag}/`)) return res.writeHead(302, { location: `${RELEASES}/${path.replace("download", "storage")}` }).end();
  const file = path.startsWith(`storage/${tag}/`) && files[path.split("/").pop()];
  return file ? res.end(file) : res.writeHead(404).end();
});
await new Promise((done) => server.listen(PORT, "127.0.0.1", done));

let count = 0;
/** Installs 0.9.0 in a folder of its own, the way the installation scripts do. */
const install = () => {
  const folder = join(dir, `program ${++count}`), program = join(folder, `konklave${ext}`);
  mkdirSync(folder);
  writeFileSync(program, old, { mode: 0o755 });
  const link = windows ? program : join(dir, `link${count}`);
  if (!windows) symlinkSync(program, link);
  const data = join(dir, `data ${count}`);
  mkdirSync(data);
  return { folder, program, data, start: () => start(data, ["x=sim"], { bin: link, update: true }) };
};
const stays = async (here, reason) => {
  const k = await here.start();
  assert.equal(k.version(), "0.9.0");
  assert.match(k.output(), reason);
  await k.stop();
  assert.ok(readFileSync(here.program).equals(old));
  assert.deepEqual(readdirSync(here.folder), [`konklave${ext}`], "nothing is left behind");
};

// macOS and Windows take the language from the system, so the messages may be German or English.
const tests = {
  async "A newer version replaces the program and starts with the same arguments"() {
    offer("0.10.0", next);
    const here = install();
    let k = await here.start();
    assert.match(k.output(), /(Aktualisiert auf|Updated to) 0\.10\.0/);
    assert.equal(k.version(), "0.10.0");
    assert.deepEqual(k.state().agents.map((a) => a.name), ["x"]);
    assert.ok(readFileSync(here.program).equals(next));
    await k.stop();
    asked = [];
    k = await here.start();
    assert.deepEqual([k.version(), asked], ["0.10.0", ["latest"]]);
    await k.stop();
    assert.deepEqual(readdirSync(here.folder), [`konklave${ext}`]);
  },
  async "The same and older versions are not downloaded"() {
    for (const name of ["0.9.0", "0.8.0"]) {
      offer(name, next);
      await stays(install(), QUIET);
      assert.deepEqual(asked, ["latest"]);
    }
  },
  async "A wrong checksum changes nothing"() {
    offer("0.10.0", next, "0".repeat(64));
    await stays(install(), /Prüfsumme stimmt nicht|checksum does not match/);
  },
  async "A program that does not start is not put in place"() {
    offer("0.10.0", Buffer.from("not a program"));
    await stays(install(), /Aktualisierung nicht möglich|update is not possible/);
  },
  async "A program that claims to be another version is not put in place"() {
    offer("0.11.0", next);
    await stays(install(), /startet hier nicht|does not start here/);
  },
  async "Nothing is downloaded without the right to write in the program folder"() {
    if (windows || process.getuid() === 0) return;
    offer("0.10.0", next);
    const here = install();
    chmodSync(here.folder, 0o555);
    await stays(here, /Aktualisierung nicht möglich|update is not possible/);
    assert.deepEqual(asked, ["latest"]);
    chmodSync(here.folder, 0o755);
  },
  async "When switched off, it does not even ask"() {
    offer("0.9.0", next);
    const here = install();
    const k = await here.start();
    assert.equal(await k.send({ type: "set_settings", settings: { ...k.state().settings, auto_update: false } }), null);
    await k.stop();
    offer("0.10.0", next);
    await stays(here, QUIET);
    assert.deepEqual(asked, []);
  },
  async "Without a network the current version starts"() {
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
    await stays(install(), QUIET);
  },
};

try {
  for (const [name, run] of Object.entries(tests)) {
    await run();
    console.log(`ok  ${name}`);
  }
} finally {
  running.forEach((p) => end(p));
  server.close();
  rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
