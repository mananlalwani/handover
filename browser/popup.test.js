const assert = require("node:assert/strict");
const test = require("node:test");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

async function popup(tab) {
  const messages = [];
  const buttons = [];
  const status = {};
  const main = {
    append(button) { buttons.push(button); },
    replaceChildren() { buttons.length = 0; },
  };
  const api = {
    tabs: {query: async () => [tab]},
    runtime: {
      async sendNativeMessage(host, request) {
        assert.equal(host, "org.handover.pages");
        messages.push(structuredClone(request));
        if (request.action === "list") return {devices: [{id: "phone", name: "Pixel"}]};
        return {accepted: true};
      },
    },
  };
  const document = {
    querySelector: element => element === "p" ? status : main,
    createElement: () => ({}),
  };
  await vm.runInNewContext(fs.readFileSync(path.join(__dirname, "extension/popup.js"), "utf8"),
    {document, browser: api, URL, TextEncoder});
  return {messages, buttons, status};
}

test("only a phone click submits the page, including the fragment", async () => {
  const url = "https://example.org/path#section";
  const {messages, buttons, status} = await popup({url, title: "Chapter\n1"});
  assert.deepEqual(messages, [{action: "list"}]);
  assert.equal(status.textContent, "https://example.org");
  await buttons[0].onclick();
  assert.deepEqual(messages[1], {action: "send", device: "phone", url, title: "Chapter1"});
  assert.equal(status.textContent, "Queued for Pixel");
  assert.equal(buttons.length, 0);
});

test("private, local and credential-bearing tabs never reach the host", async () => {
  for (const tab of [{url: "https://example.org", incognito: true},
    {url: "file:///tmp/local"}, {url: "https://name@example.org/"}]) {
    assert.deepEqual((await popup(tab)).messages, []);
  }
});
