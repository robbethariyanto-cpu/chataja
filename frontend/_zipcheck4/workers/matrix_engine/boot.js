import init from "./matrix_engine.js";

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
    console.error("Gagal menginisialisasi Web Worker matrix-engine:", err);
    self.postMessage({
      json: JSON.stringify({
        id: null,
        event: "SYNC_STATUS",
        payload: {
          state: "stopped",
          retry_in_ms: null,
          message: "Gagal memuat modul E2EE Web Worker: " + String(err),
        },
      }),
    });
  });
