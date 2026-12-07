const $ = (id) => document.getElementById(id);
const views = document.querySelectorAll("[data-view]");
const interventions = document.querySelectorAll("[data-intervention]");
const controls = ["step", "step-five", "found", "write-entry"].map($);
const number = new Intl.NumberFormat();
const worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
const requests = new Map();
let nextRequest = 0;
let workerError;
let state;
let selectedView = "world";
let selectedPlace;
let selectedVillager;
let wardOffset = 0;
let detailRevision = 0;
let running = false;
let busy = false;
let saveAfterTurn = false;
let timer;

const title = (id) => id.replaceAll("_", " ").replace(/^./, (first) => first.toUpperCase());
const setStatus = (message) => { $("status").textContent = message; };

function element(tag, text, attributes = {}) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  return node;
}

function request(command, payload = {}) {
  if (workerError) return Promise.reject(workerError);
  return new Promise((resolve, reject) => {
    const id = ++nextRequest;
    requests.set(id, { resolve, reject });
    worker.postMessage({ id, command, payload });
  });
}

worker.onmessage = ({ data }) => {
  const handler = requests.get(data.id);
  if (!handler) return;
  requests.delete(data.id);
  if (data.error) handler.reject(new Error(data.error));
  else handler.resolve(data.value);
};

worker.onerror = () => {
  workerError = new Error("The browser engine stopped. Reload this page to try again.");
  for (const handler of requests.values()) handler.reject(workerError);
  requests.clear();
  running = false;
  clearTimeout(timer);
  setStatus(workerError.message);
  updateControls();
};

function updateControls() {
  const unavailable = !state || workerError;
  for (const control of [...controls, ...interventions]) control.disabled = Boolean(unavailable || busy);
  $("step").disabled ||= Boolean(state?.halted || running);
  $("step-five").disabled ||= Boolean(state?.halted || running);
  $("play").disabled = Boolean(unavailable || state?.halted || (busy && !running));
  $("play").textContent = running ? "Pause" : "Simulate";
}

function schedule() {
  clearTimeout(timer);
  if (!running || busy) return;
  const speed = Number($("speed").value);
  timer = setTimeout(() => {
    void operate("advance", { turns: Math.max(1, speed / 10), save: false });
  }, Math.max(100, 1000 / speed));
}

async function operate(command, payload, fallback = "") {
  if (busy) return false;
  busy = true;
  updateControls();
  try {
    const { snapshot, status, warning } = await request(command, payload);
    state = snapshot;
    if (state.halted) running = false;
    $("save-warning").hidden = !warning;
    $("save-warning").textContent = warning;
    if (status || state.halted || fallback) setStatus(status || state.halted || fallback);
    render();
    return true;
  } catch (error) {
    running = false;
    setStatus(error.message);
    return false;
  } finally {
    busy = false;
    updateControls();
    if (saveAfterTurn) {
      saveAfterTurn = false;
      void operate("save", {}, "Paused.");
    } else {
      schedule();
    }
  }
}

function showView(view) {
  selectedView = view;
  for (const button of views) {
    if (button.dataset.view === view) button.setAttribute("aria-current", "true");
    else button.removeAttribute("aria-current");
    $(button.dataset.view).hidden = button.dataset.view !== view;
  }
  render();
}

function render() {
  if (!state) return;
  $("population").textContent = number.format(state.population);
  $("building-count").textContent = number.format(state.buildings);
  $("turn").textContent = number.format(state.turn);
  $("conditions").textContent = `Day ${number.format(state.day)} · ${title(state.season)} · ${title(state.time)} · ${title(state.weather)} · ${state.temperature} °C · Seed ${state.seed}`;

  const revision = ++detailRevision;
  switch (selectedView) {
    case "world": renderWorld(); break;
    case "economy": renderEconomy(revision); break;
    case "feed": renderFeed(); break;
    case "inspector": renderInspector(revision); break;
  }
}

function renderWorld() {
  for (const place of state.places) {
    let button = $("landmarks").querySelector(`[data-place="${place.id}"]`);
    if (!button) {
      button = element("button", undefined, { type: "button", class: `landmark ${place.id}`, "data-place": place.id });
      button.append(element("strong", place.title), element("small"), element("small"));
      button.addEventListener("click", () => {
        selectedPlace = place.id;
        renderWorld();
      });
      $("landmarks").append(button);
    }
    button.setAttribute("aria-pressed", String(selectedPlace === place.id));
    const present = state.villagers.filter((villager) => villager.place === place.id);
    button.children[1].textContent = `${place.stock.food} food · ${place.stock.water} water`;
    button.children[2].textContent = present.map((villager) => villager.name).join(", ") || "Empty";
  }

  const roster = $("roster");
  const rows = new Map(Array.from(roster.children, (row) => [row.dataset.name, row]));
  for (const villager of state.villagers) {
    let row = rows.get(villager.name);
    if (!row) {
      row = element("li", undefined, { "data-name": villager.name });
      const button = element("button", undefined, { type: "button" });
      button.append(element("strong", villager.name), element("span"));
      button.addEventListener("click", () => {
        selectedVillager = villager.name;
        showView("inspector");
        $("villager").focus();
      });
      row.append(button);
      roster.append(row);
    }
    row.querySelector("span").textContent = title(villager.role);
    rows.delete(villager.name);
  }
  for (const row of rows.values()) row.remove();

  const place = state.places.find((landmark) => landmark.id === selectedPlace);
  if (place) {
    const completed = place.buildings.filter((building) => building.completed_turn !== null);
    const inProgress = place.buildings.length - completed.length;
    $("district").replaceChildren(
      element("h3", place.title),
      element("p", `${place.stock.food} food · ${place.stock.water} water · ${place.stock.wood} timber · ${place.stock.herbs} herbs · ${place.stock.tools} tools · ${place.stock.coin} coin`),
      element("p", `${place.kind} · ${completed.length} completed · ${inProgress} in progress`),
    );
  }
}

function tableRow(name, values) {
  const row = element("tr");
  row.append(element("th", name, { scope: "row" }), ...values.map((value) => element("td", number.format(value))));
  return row;
}

function renderEconomy(revision) {
  $("stockpiles").replaceChildren(...state.places.map(({ title: name, stock }) =>
    tableRow(name, [stock.food, stock.water, stock.wood, stock.herbs, stock.tools, stock.coin])));
  const census = state.census;
  $("census").textContent = `Census totals · ${number.format(census.births)} births · ${number.format(census.deaths)} deaths · ${number.format(census.arrivals)} arrivals · ${number.format(census.departures ?? 0)} departures`;
  $("ward-empty").hidden = state.wardCount > 0;
  $("ward-table").hidden = state.wardCount === 0;
  $("ward-pager").hidden = state.wardCount === 0;
  if (!state.wardCount) return;

  void request("wards", { offset: wardOffset }).then(({ wards, offset, total }) => {
    if (revision !== detailRevision) return;
    wardOffset = offset;
    $("wards").replaceChildren(...wards.map((ward) =>
      tableRow(`Ward ${ward.id}`, [ward.residents, ward.housing, ward.grain, ward.water, ward.timber, ward.completed_buildings])));
    $("wards-back").disabled = offset === 0;
    $("wards-next").disabled = offset + wards.length >= total;
    $("wards-range").textContent = `${offset + 1}–${offset + wards.length} of ${total}`;
  }).catch((error) => setStatus(error.message));
}

function renderFeed() {
  const filter = $("event-filter").value;
  const items = state.events.filter((event) => filter === "all" || event[filter]);
  $("events").replaceChildren(...items.map((event) => {
    const row = element("li");
    row.append(element("small", `Turn ${event.turn} · ${event.actor} · ${title(event.place)}`), element("span", event.text));
    return row;
  }));
  if (!items.length) $("events").append(element("li", "No recent events match this view."));
}

function renderInspector(revision) {
  const select = $("villager");
  const names = state.villagers.map((villager) => villager.name);
  if (!names.includes(selectedVillager)) selectedVillager = names[0];
  if (names.join("\n") !== Array.from(select.options, (option) => option.value).join("\n")) {
    select.replaceChildren(...names.map((name) => element("option", name, { value: name })));
  }
  select.disabled = !selectedVillager;
  if (!selectedVillager) {
    $("person").textContent = "There are no living core villagers.";
    return;
  }
  select.value = selectedVillager;
  void request("inspect", { name: selectedVillager }).then((person) => {
    if (revision !== detailRevision) return;
    const content = [
      element("h3", `${person.name} · ${title(person.role)}`),
      element("p", person.persona),
      element("p", `${person.place} · ${title(person.mood)} · Health ${person.health}/10 · Hunger ${person.hunger} · Thirst ${person.thirst}`),
    ];
    if (person.goal) content.push(element("p", `Goal · ${person.goal}`));
    if (person.decision) {
      const { action, why, say, factors } = person.decision;
      const details = element("details");
      const list = element("ul");
      list.append(...factors.map(([name, value]) => element("li", `${title(name)} ${value.toFixed(2)}`)));
      details.append(element("summary", "Decision factors"), list);
      details.open = Boolean($("person").querySelector("details[open]"));
      content.push(element("h3", "Last decision"), element("p", `${title(action)} · ${title(why)}`));
      if (say) content.push(element("p", say));
      content.push(details);
    }
    if (person.memories.length) {
      const list = element("ul");
      list.append(...person.memories.map((memory) => element("li", `Turn ${memory.turn} · ${memory.text}`)));
      content.push(element("h3", "Recent memories"), list);
    }
    $("person").replaceChildren(...content);
  }).catch((error) => setStatus(error.message));
}

for (const button of views) button.addEventListener("click", () => showView(button.dataset.view));
for (const button of interventions) {
  button.addEventListener("click", () => void operate("intervene", { kind: button.dataset.intervention }));
}
$("step").addEventListener("click", () => void operate("advance", { turns: 1, save: true }, "Advanced one turn."));
$("step-five").addEventListener("click", () => void operate("advance", { turns: 5, save: true }, "Advanced five turns."));
$("play").addEventListener("click", () => {
  running = !running;
  updateControls();
  if (running) {
    setStatus("Simulation running.");
    schedule();
  } else {
    clearTimeout(timer);
    setStatus("Paused.");
    if (busy) saveAfterTurn = true;
    else void operate("save");
  }
});
$("speed").addEventListener("change", schedule);
$("event-filter").addEventListener("change", () => state && renderFeed());
$("villager").addEventListener("change", () => {
  selectedVillager = $("villager").value;
  render();
});
$("wards-back").addEventListener("click", () => {
  wardOffset = Math.max(0, wardOffset - 12);
  render();
});
$("wards-next").addEventListener("click", () => {
  wardOffset += 12;
  render();
});
$("chronicle").addEventListener("submit", async (event) => {
  event.preventDefault();
  const input = $("chronicle-text");
  const text = input.value.trim();
  if (text && await operate("chronicle", { text })) input.value = "";
});
$("new-game").addEventListener("submit", async (event) => {
  event.preventDefault();
  const field = $("seed");
  if (BigInt(field.value) > 18446744073709551615n) {
    field.setCustomValidity("Use a seed between 0 and 18446744073709551615.");
    field.reportValidity();
    return;
  }
  if (!confirm("Replace the current browser village?")) return;
  running = false;
  clearTimeout(timer);
  wardOffset = 0;
  selectedVillager = undefined;
  if (await operate("found", { seed: field.value })) field.closest("details").open = false;
});
$("seed").addEventListener("input", (event) => event.target.setCustomValidity(""));

void operate("start", {}, "Paused. Advance a turn or start the simulation.");
