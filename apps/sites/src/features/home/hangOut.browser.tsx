import { CatchTheVibe, JumpInCTA } from "@dcl/one-ui";
import "@dcl/one-ui/foundations/colors/colors.css";
import { createRoot } from "react-dom/client";

createRoot(document.getElementById("root")!).render(
  <>
    <JumpInCTA label="Shared CTA" href="#shared" />
    <CatchTheVibe
      title="Catch the vibe"
      items={[]}
      labels={{ play: "Play", pause: "Pause", mute: "Mute", unmute: "Unmute", seek: "Seek video", loading: "Loading video" }}
      carouselLabels={{ previous: "Previous", next: "Next", goTo: String, position: String }}
      hangOut={{ label: "Hang out now", href: "/play/" }}
    />
  </>,
);
