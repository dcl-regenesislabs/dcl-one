// The service worker serves the sandbox script with a Content-Security-Policy that loads no
// module and no font (service_worker.js). A worker started outside it has none, so scene code
// could load both with the origin's cookies.
export function sandboxPolicyInForce() {
  // Compute the specifier at runtime so a bundler cannot inline the empty module.
  return import(new URL("data:text/javascript,").href).then(
    () => false,
    () => true,
  );
}
