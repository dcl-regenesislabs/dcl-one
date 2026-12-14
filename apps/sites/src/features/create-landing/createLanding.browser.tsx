import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router";
import CreateLanding from "./CreateLanding";

document.body.style.margin = "0";

const client = new QueryClient();
client.setQueryData(["places", "hot-scenes"], []);
client.setQueryData(["blog", "latest"], []);

createRoot(document.getElementById("root")!).render(
  <QueryClientProvider client={client}>
    <MemoryRouter>
      <CreateLanding />
    </MemoryRouter>
  </QueryClientProvider>
);
