const assert = require("node:assert/strict");
const test = require("node:test");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

async function popup(tab, page = {}) {
  let activeTab = tab;
  const messages = [];
  const buttons = [];
  const status = {};
  const main = {
    append(button) { buttons.push(button); },
    replaceChildren() { buttons.length = 0; },
  };
  const option = {hidden: true};
  const input = {checked: true};
  const label = {};
  const api = {
    scripting: {
      async executeScript({func, target, args}) {
        assert.equal(target.tabId, tab.id);
        const result = vm.runInNewContext(`(${func})(...args)`, {
          args, location: {href: tab.url}, document: page, scrollY: 500, innerHeight: 800,
        });
        return [{result}];
      },
    },
    tabs: {query: async () => [activeTab]},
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
    querySelector: element => ({p: status, main, label: option, span: label, input})[element],
    createElement: () => ({}),
  };
  await vm.runInNewContext(fs.readFileSync(path.join(__dirname, "extension/popup.js"), "utf8"),
    {document, browser: api, URL, TextEncoder, setTimeout});
  return {messages, buttons, status, input, option, label, activate(next) { activeTab = next; }};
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

function player(overrides = {}, classes = []) {
  const video = {duration: 4500, currentTime: 83.71, ...overrides};
  return {
    querySelector: selector => selector === "#movie_player" ? {
      classList: {contains: name => classes.includes(name)},
      querySelectorAll: () => [video],
    } : null,
    querySelectorAll: () => [video],
  };
}

test("YouTube links keep the playlist and replace an old start time only on send", async () => {
  const url = "https://www.youtube.com/watch?v=example&list=series&t=3s&start=2";
  const ui = await popup({url, id: 42}, player());
  assert.equal(ui.option.hidden, false);
  assert.equal(ui.label.textContent, "Start at 1:23");
  assert.deepEqual(ui.messages, [{action: "list"}]);
  await ui.buttons[0].onclick();
  assert.equal(ui.messages[1].url, "https://www.youtube.com/watch?v=example&list=series&t=83s");
});

test("direct media uses temporal fragments and opt-out preserves the original", async () => {
  const url = "https://example.org/movie.webm?lang=en";
  for (const checked of [true, false]) {
    const ui = await popup({url}, player({currentSrc: url, currentTime: 3661.12}));
    assert.equal(ui.label.textContent, "Start at 1:01:01");
    ui.input.checked = checked;
    await ui.buttons[0].onclick();
    assert.equal(ui.messages[1].url, checked ? url + "#t=3661" : url);
  }
});

test("the closest visible section wins without sending article text", async () => {
  const url = "https://example.org/article";
  const headings = [-400, -10, 600].map((top, index) => ({
    id: ["intro", "café", "after"][index],
    getBoundingClientRect: () => ({top, width: 200, height: 24}),
  }));
  const ui = await popup({url}, {
    querySelectorAll: () => headings,
    getElementById: id => headings.find(h => h.id === id),
  });
  assert.equal(ui.label.textContent, "Start at #café");
  await ui.buttons[0].onclick();
  assert.equal(ui.messages[1].url, url + "#caf%C3%A9");
});

test("ads, live streams, unavailable positions and restricted pages fall back to the page", async () => {
  const url = "https://www.youtube.com/watch?v=example";
  for (const page of [{}, player({}, ["ad-showing"]), player({}, ["ytp-live"]),
    player({duration: Infinity}), player({currentTime: NaN}), player({ended: true}),
    player({currentTime: 0}), player({seeking: true})]) {
    const ui = await popup({url}, page);
    assert.equal(ui.option.hidden, true);
    await ui.buttons[0].onclick();
    assert.equal(ui.messages[1].url, url);
  }
});

test("existing article fragments and nonmatching media URLs stay unchanged", async () => {
  const heading = {id: "other", getBoundingClientRect: () => ({top: 0, width: 90, height: 25})};
  const article = {querySelectorAll: () => [heading], getElementById: () => heading};
  for (const [url, page] of [
    ["https://example.org/story#intentional", article],
    ["https://example.org/video.mp4", player({currentSrc: "https://example.org/other.mp4"})],
    ["https://example.org/video.mp4#t=10,30", player({currentSrc: "https://example.org/video.mp4"})],
  ]) {
    const ui = await popup({url}, page);
    assert.equal(ui.option.hidden, true);
    await ui.buttons[0].onclick();
    assert.equal(ui.messages[1].url, url);
  }
});

test("changing the active page after review cancels both plain and resume sends", async () => {
  const tab = {id: 17, url: "https://example.org/movie.webm", title: "Reviewed"};
  for (const next of [undefined, {...tab, id: 18}, {...tab, incognito: true},
    {...tab, url: tab.url + "?new"}, {...tab, url: undefined},
    {...tab, pendingUrl: "https://example.org/next"}]) {
    for (const checked of [false, true]) {
      const ui = await popup(tab, player({currentSrc: tab.url}));
      ui.input.checked = checked;
      ui.activate(next);
      await ui.buttons[0].onclick();
      assert.deepEqual(ui.messages, [{action: "list"}]);
      assert.match(ui.status.textContent, /page changed/i);
      assert.equal(ui.buttons.length, 0);
    }
  }
});

test("a changing player title never replaces the reviewed title", async () => {
  const tab = {id: 17, url: "https://example.org/movie.webm", title: "Reviewed"};
  const ui = await popup(tab, player({currentSrc: tab.url}));
  ui.activate({...tab, title: "New title"});
  await ui.buttons[0].onclick();
  assert.equal(ui.messages[1].title, tab.title);
  assert.equal(ui.messages[1].url, tab.url + "#t=83");
});
