// @vitest-environment jsdom
import { act } from "@testing-library/react";
import { hydrateRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { createRoutesStub } from "react-router";
import { describe, expect, it, vi } from "vitest";

import { Layout, RouteHeadScripts } from "./root";
import { handle as downloadSuccessHandle } from "./routes/download_success";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

// The literal text, not the exported constant: a change to the script that runs before hydration must fail here.
const EMBED_BOOT = '(function(){try{if(self!==top)document.documentElement.setAttribute("data-embed","1")}catch(e){}})()';

describe("root document head", () => {
  it("runs the embed boot script inline in <head>, before the page renders", () => {
    const Stub = createRoutesStub([{ id: "root", path: "/", Component: () => <Layout>{null}</Layout> }]);
    const html = renderToString(<Stub initialEntries={["/"]} />);
    const head = html.slice(html.indexOf("<head>"), html.indexOf("</head>"));
    expect(head).toContain(`<script>${EMBED_BOOT}</script>`);
  });

  it("uses the download confirmation's requested language in the server-rendered document", () => {
    const Stub = createRoutesStub([{
      id: "root",
      path: "/",
      Component: () => <Layout>{null}</Layout>,
      children: [{ id: "routes/download_success", path: "download_success", handle: downloadSuccessHandle }],
    }]);
    const html = renderToString(
      <Stub
        initialEntries={["/download_success?lang=es"]}
        hydrationData={{ loaderData: { root: { locale: "fr" }, "routes/download_success": { locale: "es" } } }}
      />,
    );
    expect(html).toContain('<html lang="es"');
  });

  describe("when the root loader read the node's network", () => {
    it("should publish its network id before any module reads the page's environment", () => {
      const Stub = createRoutesStub([{ id: "root", path: "/", Component: () => <Layout>{null}</Layout> }]);
      const html = renderToString(
        <Stub initialEntries={["/"]} hydrationData={{ loaderData: { root: { nodeNetworkId: 11155111 } } }} />,
      );
      const head = html.slice(html.indexOf("<head>"), html.indexOf("</head>"));
      expect(head).toMatch(/window\.__DCL_PUBLIC__=\{[^<]*(&quot;|")nodeNetworkId(&quot;|"):11155111[,}]/);
    });
  });

  it("runs a route's head script inline in <head> of the document the server sends", () => {
    const Stub = createRoutesStub([{ id: "root", path: "/", Component: () => <Layout>{null}</Layout>, handle: { headScript: "/*cart*/" } }]);
    const html = renderToString(<Stub initialEntries={["/"]} />);
    const head = html.slice(html.indexOf("<head>"), html.indexOf("</head>"));
    expect(head).toContain("<script>/*cart*/</script>");
  });

  it("hydrates the empty text of the browser bundle over the server's script, without a mismatch", async () => {
    const page = (headScript: string) =>
      createRoutesStub([{ id: "root", path: "/", Component: () => <div><RouteHeadScripts /><p>after</p></div>, handle: { headScript } }]);
    const Server = page("/*cart*/");
    const Browser = page("");
    const container = document.createElement("div");
    container.innerHTML = renderToString(<Server initialEntries={["/"]} />);
    const onRecoverableError = vi.fn();
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    await act(async () => void hydrateRoot(container, <Browser initialEntries={["/"]} />, { onRecoverableError }));
    expect(onRecoverableError).not.toHaveBeenCalled();
    expect(consoleError).not.toHaveBeenCalled();
    expect(container.querySelector("script")?.textContent).toBe("/*cart*/");
    consoleError.mockRestore();
  });
});
