
let activeRelease = null;

export function tryAcquireLeaderLock(lockName, onAcquired, onUnavailable) {
    if (!navigator.locks || typeof navigator.locks.request !== "function") {
        onAcquired();
        return;
    }
    navigator.locks.request(lockName, { ifAvailable: true }, (lock) => {
        if (!lock) {
            onUnavailable();
            return Promise.resolve();
        }
        return new Promise((resolve) => {
            activeRelease = () => {
                activeRelease = null;
                resolve();
            };
            onAcquired();
        });
    }).catch(() => {
        onUnavailable();
    });
}

export function requestLeaderLockQueued(lockName, onAcquired) {
    if (!navigator.locks || typeof navigator.locks.request !== "function") {
        onAcquired();
        return;
    }
    navigator.locks.request(lockName, (lock) => {
        return new Promise((resolve) => {
            activeRelease = () => {
                activeRelease = null;
                resolve();
            };
            onAcquired();
        });
    }).catch((err) => {
        console.error("Web Lock takeover error:", err);
    });
}

export function releaseLeaderLock() {
    if (typeof activeRelease === "function") {
        const fn = activeRelease;
        activeRelease = null;
        fn();
        return true;
    }
    return false;
}
