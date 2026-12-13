import { createRoot } from "react-dom/client";
import { MemoryRouter, Route, Routes } from "react-router";
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/apps/sites/profile-tokens.css";
import "./app.css";
import { SubmitHangoutView } from "@dcl/one-ui";
import { emptyDraft } from "@/data/lib/catalyst/landings/submit-hangout";
import SubmitHangout from "@/features/social/submit-hangout/SubmitHangout";

const viewport = document.createElement("meta");
viewport.name = "viewport";
viewport.content = "width=device-width, initial-scale=1";
document.head.append(viewport);
const root = createRoot(document.getElementById("root")!);

function renderEditor() {
  const fixture = window.location.hash.slice(1);
  const editing = fixture.startsWith("edit-");
  const draft = { ...emptyDraft(), name: `Open studio ${fixture}`, startDate: "2099-07-01", startTime: "19:00" };
  const editorPath = editing ? "/events/edit-event/fixture" : "/events/new-event";

  root.render(
    <MemoryRouter key={fixture} initialEntries={[editorPath]}>
      <Routes>
        <Route path={editorPath} element={
          <SubmitHangoutView>
            <SubmitHangout
              editor signedIn draft={draft} categories={[]}
              mode={editing ? "edit" : "create"}
              onDelete={editing ? () => undefined : undefined}
              upload={async () => { throw new Error("Uploads are unavailable in the editor action fixture"); }}
              submit={async () => ({ id: "fixture", approved: false })}
              track={() => undefined}
              trackCtx={{ sid: "test", story: "landings/submit-hangout", variant: "wizard" }}
            />
          </SubmitHangoutView>
        } />
        <Route path="/events" element={<main aria-label="Events"><h1>Events</h1></main>} />
      </Routes>
    </MemoryRouter>,
  );
}

window.addEventListener("hashchange", renderEditor);
renderEditor();
