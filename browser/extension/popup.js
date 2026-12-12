const api = globalThis.browser ?? chrome;
const statusLine = document.querySelector("p");
const targets = document.querySelector("main");

async function request(message) {
  const reply = await api.runtime.sendNativeMessage("org.handover.pages", message);
  if (reply.error) throw new Error(reply.error);
  return reply;
}

function unavailable() {
  statusLine.textContent = "Couldn’t reach Handover. Check the native host and desktop connection.";
}

async function show() {
  const [tab] = await api.tabs.query({active: true, currentWindow: true});
  if (!tab || tab.incognito || !/^https?:\/\//i.test(tab.url)) {
    statusLine.textContent = "Choose a regular web page.";
    return;
  }
  const url = new URL(tab.url);
  if (url.username || url.password || new TextEncoder().encode(tab.url).length > 8192) {
    statusLine.textContent = "This address can’t be shared.";
    return;
  }
  const {devices} = await request({action: "list"});
  statusLine.textContent = devices.length ? url.origin : "No paired phones connected.";
  for (const {id, name} of devices) {
    const button = document.createElement("button");
    const duplicate = devices.some(d => d.id !== id && d.name === name);
    button.textContent = duplicate ? name + " · " + id.slice(-8) : name;
    button.onclick = async () => {
      targets.replaceChildren();
      statusLine.textContent = "Sending…";
      try {
        const title = Array.from(tab.title ?? "").slice(0, 240).join("").replace(/[\x00-\x1f\x7f-\x9f]/g, "");
        const result = await request({action: "send", device: id, url: tab.url, title});
        statusLine.textContent = result.accepted ? "Queued for " + name : "Page wasn’t queued.";
      } catch { unavailable(); }
    };
    targets.append(button);
  }
}
show().catch(unavailable);
