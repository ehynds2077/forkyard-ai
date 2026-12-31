import assert from "node:assert/strict";
import test from "node:test";
import { downloads, installerLinks } from "../src/downloads.mjs";

const release = {
  tag_name: "v1.2.3",
  assets: ["macos.dmg", "windows-x64.zip"].map(suffix => ({
    name: `Forkyard-1.2.3-${suffix}`,
    state: "uploaded",
  })),
};

test("direct links use the published release and both expected assets", () => {
  const base = "https://github.com/ehynds2077/forkyard-ai/releases/download/v1.2.3";
  assert.deepEqual(installerLinks(release), {
    mac: `${base}/Forkyard-1.2.3-macos.dmg`,
    windows: `${base}/Forkyard-1.2.3-windows-x64.zip`,
    version: "1.2.3",
  });
});

test("prefer the notarized app ZIP once its upload completes", () => {
  const zip = { name: "Forkyard-1.2.3-macos.zip", state: "new" };
  const both = { ...release, assets: [...release.assets, zip] };
  assert.equal(installerLinks(both).mac, installerLinks(release).mac);
  zip.state = "uploaded";
  assert.ok(installerLinks(both).mac.endsWith(`/${zip.name}`));
  const zipOnly = { ...release, assets: [zip, release.assets[1]] };
  assert.deepEqual(installerLinks(zipOnly), installerLinks(both));
});

test("a Pages build uses verified release metadata without a second API call", async t => {
  const fetch = t.mock.method(globalThis, "fetch", () => assert.fail("unexpected API call"));
  assert.deepEqual(await downloads(JSON.stringify(release)), installerLinks(release));
  assert.equal(fetch.mock.callCount(), 0);
});

test("a partial upload or an unavailable API sends visitors to GitHub", async t => {
  const fetch = t.mock.method(globalThis, "fetch");
  const latest = "https://github.com/ehynds2077/forkyard-ai/releases/latest";
  for (const response of [
    Response.json({ ...release, assets: release.assets.slice(1) }),
    new Response(null, { status: 503 }),
  ]) {
    fetch.mock.mockImplementation(async () => response);
    assert.deepEqual(await downloads(""), { mac: latest, windows: latest, version: null });
  }
});
