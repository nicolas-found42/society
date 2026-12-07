import init, { Game } from "./engine/society.js";
import { loadSave, openSaves, writeSave } from "./saves.js";

let game;
let database;
let revision;
let preserveSave = false;
let warning = "";
let savedAt = 0;

async function initialize() {
  await init();
  try {
    database = await openSaves();
    const save = await loadSave(database);
    revision = save?.revision;
    if (save) {
      preserveSave = true;
      if (save.version !== 1) throw new Error("This save uses an unsupported version.");
      game = Game.restore(save.checkpoint);
      preserveSave = false;
    }
  } catch (error) {
    if (!preserveSave) database = undefined;
    warning = preserveSave
      ? `Saved village could not be opened. It is preserved until you choose New village. ${message(error)}`
      : "Browser storage is unavailable. This village will be lost when you leave.";
  }
  game ??= new Game(7n);
  return result(preserveSave ? "Opened a temporary village." : revision ? "Resumed the saved village." : "");
}

function message(error) {
  return error instanceof Error ? error.message : String(error);
}

async function save() {
  if (!database || preserveSave) return;
  try {
    revision = await writeSave(database, game.checkpoint(), revision);
    warning = "";
  } catch (error) {
    warning = `Browser save failed. ${message(error)}`;
  } finally {
    savedAt = performance.now();
  }
}

function result(status = "") {
  return { snapshot: JSON.parse(game.snapshot()), status, warning };
}

async function handle({ command, payload }) {
  switch (command) {
    case "start":
      return initialize();
    case "advance": {
      let status = "";
      try {
        game.advance(payload.turns);
      } catch (error) {
        status = message(error);
      }
      if (payload.save || performance.now() - savedAt >= 2000) await save();
      return result(status);
    }
    case "intervene": {
      const status = game.intervene(payload.kind);
      await save();
      return result(status);
    }
    case "chronicle":
      game.write_chronicle(payload.text);
      await save();
      return result("Recorded in the village chronicle.");
    case "found": {
      const next = new Game(BigInt(payload.seed));
      game.free();
      game = next;
      preserveSave = false;
      await save();
      return result("Founded a new village.");
    }
    case "save":
      await save();
      return result();
    case "inspect":
      return JSON.parse(game.inspect(payload.name));
    case "wards":
      return JSON.parse(game.wards(payload.offset));
    default:
      throw new Error("Unknown browser command.");
  }
}

let queue = Promise.resolve();
self.onmessage = ({ data }) => {
  queue = queue.then(async () => {
    try {
      self.postMessage({ id: data.id, value: await handle(data) });
    } catch (error) {
      self.postMessage({ id: data.id, error: message(error) });
    }
  });
};
