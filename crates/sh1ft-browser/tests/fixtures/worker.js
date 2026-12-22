// Answers the page that started it, proof that the worker runs.
onmessage = (message) => postMessage(`${message.data} - réponse du worker`);
