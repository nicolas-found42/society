const store = "villages";
const key = "active";

export function openSaves() {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open("society-browser", 1);
    request.onupgradeneeded = () => request.result.createObjectStore(store);
    request.onsuccess = () => {
      const db = request.result;
      db.onversionchange = () => db.close();
      resolve(db);
    };
    request.onerror = () => reject(request.error);
    request.onblocked = () => reject(new Error("Another tab is blocking the save database."));
  });
}

export function loadSave(db) {
  return new Promise((resolve, reject) => {
    const request = db.transaction(store).objectStore(store).get(key);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

export function writeSave(db, checkpoint, previousRevision) {
  return new Promise((resolve, reject) => {
    const transaction = db.transaction(store, "readwrite");
    const villages = transaction.objectStore(store);
    const read = villages.get(key);
    const revision = crypto.randomUUID();
    let conflict = false;
    read.onsuccess = () => {
      // Check and replace in one transaction so a stale tab cannot overwrite a newer village.
      if (read.result?.revision !== previousRevision) {
        conflict = true;
        transaction.abort();
        return;
      }
      villages.put({ version: 1, checkpoint, revision }, key);
    };
    transaction.oncomplete = () => resolve(revision);
    transaction.onabort = () => reject(conflict
      ? new Error("Another tab saved a newer village. Reload to resume that save.")
      : transaction.error ?? new Error("The save transaction was interrupted."));
  });
}
