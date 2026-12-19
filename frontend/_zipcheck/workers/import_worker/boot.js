import init from "./import_worker.js";

const pendingEvents = [];
let initialized = false;

self.onmessage = (evt) => {
  if (!initialized) {
    pendingEvents.push(evt);
  }
};

init()
  .then(() => {
    initialized = true;
    const rustHandler = self.onmessage;
    if (typeof rustHandler === "function") {
      for (const evt of pendingEvents.splice(0, pendingEvents.length)) {
        rustHandler(evt);
      }
    }
  })
  .catch((err) => {
    console.error("Gagal menginisialisasi Web Worker import-worker:", err);
  });
