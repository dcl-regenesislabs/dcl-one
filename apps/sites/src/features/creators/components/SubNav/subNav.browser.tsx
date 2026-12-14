import "@dcl/one-ui/foundations/colors/colors.css";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { SubNav } from "./SubNav";

document.body.style.margin = "0";

createRoot(document.getElementById("root")!).render(
  <QueryClientProvider client={new QueryClient()}>
    <MemoryRouter initialEntries={["/create"]}>
      <SubNav landing />
      <div style={{ height: 3000 }} />
    </MemoryRouter>
  </QueryClientProvider>,
);
