// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Carousel, type CarouselLabels, CatchTheVibe, ComeHangOut, WeeklyRituals } from "@dcl/one-ui";
import { downloadActions } from "../download/actions";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$:
      () =>
      <T,>(type: T) =>
        type,
  }),
);
let labels: CarouselLabels;
let clips: Parameters<typeof CatchTheVibe>[0]["items"];
let play: ReturnType<typeof vi.spyOn>;
let pause: ReturnType<typeof vi.spyOn>;
let wide: boolean;
let reduced: boolean;
let mediaListeners: Map<string, () => void>;
function renderCarousel(autoplayDelay = 0) {
  return render(
    <>
      <h2 id="rituals">Rituals</h2>
      <Carousel
        labelledBy="rituals"
        autoplayDelay={autoplayDelay}
        items={["one", "two"]}
        getKey={(s) => s}
        labels={labels}
        renderSlide={(s) => (
          <a href={`/${s}`}>
            <img src="/slide.webp" alt={s} />
          </a>
        )}
      />
    </>,
  );
}
function renderVibe() {
  return render(
    <CatchTheVibe
      title="Clips"
      items={clips}
      labels={{ play: "Play", pause: "Pause", mute: "Mute", unmute: "Unmute", seek: "Seek video", loading: "Loading video" }}
      carouselLabels={labels}
    />,
  );
}
/** A play() that stays pending until the test rejects it. */
function pendingPlay() {
  let reject!: (reason: unknown) => void;
  play.mockReturnValueOnce(
    new Promise<void>((_, fail) => {
      reject = fail;
    }),
  );
  return (reason: unknown) => reject(reason);
}

beforeEach(() => {
  labels = {
    previous: "Previous",
    next: "Next",
    goTo: (n: number) => `Slide ${n}`,
    position: (n: number, total: number) => `${n} of ${total}`,
  };
  clips = [
    {
      id: "a",
      image: "/poster.webp",
      video: "/clip.mp4",
      creator: { name: "A" },
    },
  ];
  wide = true;
  reduced = false;
  mediaListeners = new Map();
  vi.stubGlobal(
    "matchMedia",
    vi.fn((query: string) => ({
      get matches() {
        if (query === "(prefers-reduced-motion: reduce)") return reduced;
        return query.includes("min-width")
          ? wide
          : query.includes("no-preference");
      },
      addEventListener: (_: string, callback: () => void) =>
        mediaListeners.set(query, callback),
      removeEventListener: vi.fn(),
    })),
  );
  vi.stubGlobal(
    "PointerEvent",
    class extends MouseEvent {
      pointerId: number;
      pointerType: string;
      constructor(type: string, init: PointerEventInit = {}) {
        super(type, init);
        this.pointerId = init.pointerId ?? 1;
        this.pointerType = init.pointerType ?? "mouse";
      }
    },
  );
  play = vi
    .spyOn(HTMLMediaElement.prototype, "play")
    .mockResolvedValue(undefined);
  pause = vi
    .spyOn(HTMLMediaElement.prototype, "pause")
    .mockImplementation(() => {});
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("carousel pointer lifecycle", () => {
  describe("when the visitor prefers reduced motion", () => {
    beforeEach(() => {
      reduced = true;
    });

    describe.each(["Previous", "Next"])("and %s wraps around", (direction) => {
      it("should keep the track on the canonical copy", () => {
        const { container } = renderCarousel();
        fireEvent.click(screen.getByRole("button", { name: direction }));

        const track = container.querySelector("[data-animated]")!;
        expect(track.getAttribute("style")).toContain("--carousel-position: 3");
      });
    });
  });

  describe("when a drag starts during a transition", () => {
    describe("and the transition is an in-flight clone", () => {
      it("should settle it before the drag interrupts the transition", () => {
        const { container } = renderCarousel();
        const carousel = container.querySelector(
          '[aria-roledescription="carousel"]',
        )!;
        fireEvent.click(screen.getByRole("button", { name: "Previous" }));
        expect(container.querySelector('[data-animated="true"]')).toBeTruthy();

        fireEvent.pointerDown(carousel, {
          button: 0,
          pointerId: 1,
          pointerType: "mouse",
          clientX: 100,
          clientY: 0,
        });

        const track = container.querySelector("[data-animated]")!;
        expect(track.getAttribute("data-animated")).toBe("false");
        expect(track.getAttribute("style")).toContain("--carousel-position: 3");
      });
    });

    describe("and the transition is in range", () => {
      it("should disable the transition before the drag starts", () => {
        const { container } = renderCarousel();
        const carousel = container.querySelector(
          '[aria-roledescription="carousel"]',
        )!;
        fireEvent.click(screen.getByRole("button", { name: "Next" }));
        expect(container.querySelector('[data-animated="true"]')).toBeTruthy();

        fireEvent.pointerDown(carousel, {
          button: 0,
          pointerId: 1,
          pointerType: "mouse",
          clientX: 100,
          clientY: 0,
        });

        expect(container.querySelector('[data-animated="false"]')).toBeTruthy();
        expect(
          container.querySelector("[data-animated]")?.getAttribute("style"),
        ).toContain("--carousel-position: 3");
      });
    });
  });

  describe("when a short drag is released outside before capture", () => {
    it("should clear the drag and ignore later buttonless movement", () => {
      const { container } = renderCarousel();
      const carousel = container.querySelector(
        '[aria-roledescription="carousel"]',
      )!;
      fireEvent.pointerDown(carousel, {
        button: 0,
        buttons: 1,
        clientX: 100,
        clientY: 100,
      });
      fireEvent.pointerMove(carousel, { buttons: 1, clientX: 120, clientY: 100 });
      expect(carousel.getAttribute("data-dragging")).toBe("true");
      fireEvent.pointerLeave(carousel, {
        buttons: 1,
        clientX: 130,
        clientY: 200,
      });
      fireEvent.pointerUp(window, { buttons: 0, clientX: 130, clientY: 200 });
      fireEvent.pointerMove(carousel, { buttons: 0, clientX: 300, clientY: 100 });
      expect(carousel.getAttribute("data-dragging")).toBe("false");
      expect(container.querySelector("[style]")?.getAttribute("style")).toContain(
        "--carousel-drag: 0px",
      );
      expect(screen.getByRole("group", { name: "1 of 2" })).toBeTruthy();
    });
  });

  describe("when a drag loses capture or the pointer is cancelled", () => {
    it("should cancel the drag without changing slides", () => {
      const { container, unmount } = renderCarousel();
      const carousel = container.querySelector(
        '[aria-roledescription="carousel"]',
      )!;
      for (const end of ["lostPointerCapture", "pointerCancel"] as const) {
        fireEvent.pointerDown(carousel, {
          button: 0,
          buttons: 1,
          clientX: 100,
          clientY: 100,
        });
        fireEvent.pointerMove(carousel, {
          buttons: 1,
          clientX: 120,
          clientY: 100,
        });
        fireEvent[end](carousel);
        expect(carousel.getAttribute("data-dragging")).toBe("false");
      }
      expect(screen.getByRole("group", { name: "1 of 2" })).toBeTruthy();
      unmount();
      fireEvent.pointerUp(window, { buttons: 0 });
    });
  });

  describe("when capture is lost during a pressed mouse drag", () => {
    it("should finish the swipe on pointer up", () => {
      const { container } = renderCarousel();
      const carousel = container.querySelector(
        '[aria-roledescription="carousel"]',
      )!;
      const pointer = { pointerType: "mouse", clientY: 100 };
      fireEvent.pointerDown(carousel, {
        ...pointer,
        button: 0,
        buttons: 1,
        clientX: 100,
      });
      fireEvent.pointerMove(carousel, {
        ...pointer,
        buttons: 1,
        clientX: 47,
      });
      fireEvent.lostPointerCapture(carousel, {
        ...pointer,
        buttons: 1,
        clientX: 38,
      });
      expect(carousel.getAttribute("data-dragging")).toBe("true");
      fireEvent.pointerUp(carousel, { ...pointer, buttons: 0, clientX: 38 });
      expect(screen.getByRole("group", { name: "2 of 2" })).toBeTruthy();
    });
  });

  describe("when a slide link is clicked or touched vertically", () => {
    it("should preserve normal anchor clicks and vertical touch while suppressing native drag", () => {
      const { container } = renderCarousel();
      const carousel = container.querySelector(
        '[aria-roledescription="carousel"]',
      )!;
      const anchor = screen.getByRole("link");
      const click = vi.fn((event: Event) => event.preventDefault());
      anchor.addEventListener("click", click);
      fireEvent.pointerDown(anchor, {
        button: 0,
        buttons: 1,
        clientX: 100,
        clientY: 100,
      });
      fireEvent.pointerUp(anchor, { buttons: 0, clientX: 100, clientY: 100 });
      fireEvent.click(anchor);
      expect(click).toHaveBeenCalledOnce();
      expect(fireEvent.dragStart(anchor)).toBe(false);
      fireEvent.pointerDown(carousel, {
        pointerType: "touch",
        button: 0,
        clientX: 100,
        clientY: 100,
      });
      fireEvent.pointerMove(carousel, {
        pointerType: "touch",
        clientX: 105,
        clientY: 220,
      });
      fireEvent.pointerUp(carousel, {
        pointerType: "touch",
        clientX: 105,
        clientY: 220,
      });
      expect(screen.getByRole("group", { name: "1 of 2" })).toBeTruthy();
    });
  });

  describe("when a pointer starts on the mobile clip controls", () => {
    beforeEach(() => {
      wide = false;
      clips = ["A", "B", "C"].map((name) => ({
        ...clips[0]!,
        id: name,
        creator: { name },
      }));
      renderVibe();
    });

    function slideControl(name: string) {
      return within(screen.getByRole("group", { name: "1 of 3" })).getByRole(
        "button",
        { name },
      );
    }

    function swipe(control: Element, dx: number, pointerType = "touch") {
      const start = { pointerType, buttons: 1, clientX: 100, clientY: 100 };
      const end = { ...start, clientX: start.clientX + dx };
      fireEvent.pointerDown(control, start);
      fireEvent.pointerMove(control, end);
      fireEvent.pointerUp(control, { ...end, buttons: 0 });
    }

    it.each(["mouse", "touch"])(
      "should advance from the play overlay with %s without playing the old clip",
      (pointerType) => {
        const control = slideControl("Play: A");
        swipe(control, -90, pointerType);
        expect(fireEvent.click(control)).toBe(false);
        expect(screen.getByRole("group", { name: "2 of 3" })).toBeTruthy();
        expect(play).not.toHaveBeenCalled();
      },
    );

    it.each([
      ["Pause: A", "touch"],
      ["Mute", "touch"],
      ["Pause: A", "mouse"],
    ])(
      "should go back from the playing clip's %s control with %s",
      async (name, pointerType) => {
        await act(async () => fireEvent.click(slideControl("Play: A")));
        swipe(slideControl(name), 90, pointerType);
        expect(screen.getByRole("group", { name: "3 of 3" })).toBeTruthy();
        expect(play).toHaveBeenCalledOnce();
      },
    );

    it("should leave the next clip stopped when it slides under the pointer", () => {
      swipe(slideControl("Play: A"), -90, "mouse");
      const next = screen.getByRole("group", { name: "2 of 3" });
      fireEvent.mouseEnter(within(next).getByRole("button", { name: "Play: B" }));
      expect(play).not.toHaveBeenCalled();
    });

    it.each(["mouse", "touch"])(
      "should keep a %s drag on a pagination button out of slide navigation",
      (pointerType) => {
        swipe(screen.getByRole("button", { name: "Slide 2" }), -90, pointerType);
        expect(screen.getByRole("group", { name: "1 of 3" })).toBeTruthy();
      },
    );
  });

  describe("when the controls wrap around", () => {
    beforeEach(() => {
      renderCarousel();
      fireEvent.click(screen.getByRole("button", { name: "Previous" }));
    });

    it("should show the last slide", () => {
      expect(
        screen
          .getByRole("group", { name: "2 of 2" })
          .querySelector("a")
          ?.getAttribute("href"),
      ).toBe("/two");
    });

    it("should keep the active slide keyboard reachable", () => {
      fireEvent.keyDown(screen.getByRole("group", { name: "2 of 2" }), {
        key: "ArrowRight",
      });
      expect(screen.getByRole("group", { name: "1 of 2" })).toBeTruthy();
    });
  });

  describe("when a page dot is pressed", () => {
    beforeEach(() => {
      renderCarousel();
    });

    it("should mark the first slide's dot as current before any press", () => {
      expect(
        screen.getByRole("button", { name: "Slide 1" }).getAttribute("aria-current"),
      ).toBe("true");
      expect(
        screen.getByRole("button", { name: "Slide 2" }).getAttribute("aria-current"),
      ).toBeNull();
    });

    it("should show that slide and move the current mark to its dot", () => {
      fireEvent.click(screen.getByRole("button", { name: "Slide 2" }));
      expect(
        screen
          .getByRole("group", { name: "2 of 2" })
          .querySelector("a")
          ?.getAttribute("href"),
      ).toBe("/two");
      expect(
        screen.getByRole("button", { name: "Slide 2" }).getAttribute("aria-current"),
      ).toBe("true");
      expect(
        screen.getByRole("button", { name: "Slide 1" }).getAttribute("aria-current"),
      ).toBeNull();
    });
  });

  describe("when Your Weekly Rituals has more than one card", () => {
    let container: HTMLElement;

    beforeEach(() => {
      ({ container } = render(
        <WeeklyRituals
          title="Your Weekly Rituals"
          cards={["one", "two"].map((id) => ({
            id,
            title: id,
            href: `/${id}`,
            image: "/slide.webp",
            mobileImage: "/slide.webp",
          }))}
          labels={labels}
        />,
      ));
    });

    it("should render only the side arrows", () => {
      expect(container.querySelectorAll('button[aria-label="Previous"]')).toHaveLength(1);
      expect(container.querySelectorAll('button[aria-label="Next"]')).toHaveLength(1);
    });

    it("should select the card and update the current dot when a dot is pressed", () => {
      fireEvent.click(screen.getByRole("button", { name: "Slide 2" }));

      expect(screen.getByRole("group", { name: "2 of 2" })).toBeTruthy();
      expect(screen.getByRole("button", { name: "Slide 2" }).getAttribute("aria-current")).toBe("true");
    });
  });

  describe.each([
    ["narrower than 991px", false],
    ["991px or wider", true],
  ])("when the screen is %s", (_, isWide) => {
    // NavArrow, the pill's arrow, has an appearance and no Button variant; the desktop hover arrows are Buttons.
    const isNavArrow = (button: HTMLElement) =>
      button.hasAttribute("data-appearance") && !button.hasAttribute("data-variant");
    const pillArrow = (name: string) => {
      const arrows = screen.getAllByRole("button", { name });
      expect(arrows).toHaveLength(1);
      expect(isNavArrow(arrows[0]!)).toBe(true);
      return arrows[0] as HTMLButtonElement;
    };
    const slideHref = (name: string) =>
      screen.getByRole("group", { name }).querySelector("a")?.getAttribute("href");

    beforeEach(() => {
      wide = isWide;
    });

    function renderThree() {
      return render(
        <>
          <h2 id="rituals">Rituals</h2>
          <Carousel
            labelledBy="rituals"
            items={["one", "two", "three"]}
            getKey={(s) => s}
            labels={labels}
            renderSlide={(s) => <a href={`/${s}`}>{s}</a>}
          />
        </>,
      );
    }

    it("should move to the next slide with the pill's next arrow", () => {
      renderThree();
      fireEvent.click(pillArrow("Next"));
      expect(slideHref("2 of 3")).toBe("/two");
      expect(
        screen.getByRole("button", { name: "Slide 2" }).getAttribute("aria-current"),
      ).toBe("true");
    });

    it("should keep the previous arrow on at the first slide and wrap to the last", () => {
      renderThree();
      const previous = pillArrow("Previous");
      expect(previous.disabled).toBe(false);
      fireEvent.click(previous);
      expect(slideHref("3 of 3")).toBe("/three");
    });

    it("should show the slide of a pressed dot", () => {
      renderCarousel();
      fireEvent.click(screen.getByRole("button", { name: "Slide 2" }));
      expect(slideHref("2 of 2")).toBe("/two");
    });

    it("should draw the page dots as Figma's pill dots, not decentraland.org's plain white ones", () => {
      renderThree();
      const dots = screen.getByRole("button", { name: "Slide 1" }).parentElement!;
      expect(dots.getAttribute("data-appearance")).toBe("lobby");
      // The dots sit in the pill beside its arrows: PaginationDots, inside the pill's dots slot, inside the pill.
      expect(dots.parentElement?.parentElement?.contains(pillArrow("Next"))).toBe(true);
    });

    it("should page Catch the Vibe's clips with the dots, without the pill's arrows", () => {
      clips = [...clips, { ...clips[0]!, id: "b", creator: { name: "B" } }];
      renderVibe();
      expect(screen.queryByRole("button", { name: "Next" })).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Slide 2" }));
      expect(screen.getByRole("group", { name: "2 of 2" })).toBeTruthy();
    });

    it("should draw no pill for a single slide", () => {
      render(
        <Carousel
          labelledBy="rituals"
          items={["one"]}
          getKey={(s) => s}
          labels={labels}
          renderSlide={(s) => <a href={`/${s}`}>{s}</a>}
        />,
      );
      expect(screen.queryByRole("button", { name: "Previous" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Slide 1" })).toBeNull();
    });

    it("should keep the hover arrows out of the tab order and the accessibility tree, and working for the pointer", () => {
      const { container } = renderThree();
      const hover = [...container.querySelectorAll<HTMLButtonElement>("button")].filter(
        (button) => !isNavArrow(button) && button.getAttribute("aria-label") === "Next",
      );
      expect(hover).toHaveLength(1);
      expect(hover[0]!.tabIndex).toBe(-1);
      expect(hover[0]!.closest('[aria-hidden="true"]')).not.toBeNull();
      // Pressing it takes no focus, which would rest inside aria-hidden.
      expect(fireEvent.mouseDown(hover[0]!)).toBe(false);
      fireEvent.click(hover[0]!);
      expect(slideHref("2 of 3")).toBe("/two");
    });
  });

  describe("when the carousel has a single slide", () => {
    it("should render no page dots", () => {
      render(
        <Carousel
          labelledBy="rituals"
          items={["one"]}
          getKey={(s) => s}
          labels={labels}
          renderSlide={(s) => <a href={`/${s}`}>{s}</a>}
        />,
      );
      expect(screen.queryByRole("button", { name: "Slide 1" })).toBeNull();
    });
  });
});

describe("carousel autoplay", () => {
  describe("when the carousel autoplays and is hovered, dragged and cancelled", () => {
    beforeEach(() => {
      vi.useFakeTimers();
    });

    it("should pause on hover and drag, then resume after cancellation", () => {
      const { container } = renderCarousel(100);
      const carousel = container.querySelector(
        '[aria-roledescription="carousel"]',
      )!;
      act(() => vi.advanceTimersByTime(100));
      expect(screen.getByRole("group", { name: "2 of 2" })).toBeTruthy();
      fireEvent.pointerEnter(carousel, { pointerType: "mouse" });
      act(() => vi.advanceTimersByTime(500));
      expect(screen.getByRole("group", { name: "2 of 2" })).toBeTruthy();
      fireEvent.pointerLeave(carousel, { pointerType: "mouse" });
      fireEvent.pointerDown(carousel, {
        button: 0,
        buttons: 1,
        clientX: 100,
        clientY: 100,
      });
      act(() => vi.advanceTimersByTime(500));
      expect(screen.getByRole("group", { name: "2 of 2" })).toBeTruthy();
      fireEvent.pointerCancel(carousel);
      act(() => vi.advanceTimersByTime(100));
      expect(screen.getByRole("group", { name: "1 of 2" })).toBeTruthy();
      fireEvent.pointerDown(screen.getByRole("button", { name: "Next" }), {
        button: 0,
        buttons: 1,
      });
      expect(carousel.getAttribute("data-dragging")).toBe("false");
    });
  });
});

describe("clip playback intent", () => {
  it("keeps the poster paused on pointer hover and leave", () => {
    const { container } = renderVibe();
    const card = container.querySelector("ul > li")!;
    fireEvent.mouseEnter(card);
    expect(play).not.toHaveBeenCalled();
    fireEvent.mouseLeave(card);
    expect(card.querySelector("[aria-pressed]")?.getAttribute("aria-pressed")).toBe("false");
  });

  it("keeps the selected time on pause, seek and resume", async () => {
    const { container } = renderVibe();
    const card = container.querySelector("ul > li")!;
    const media = card.querySelector("video")!;
    Object.defineProperty(media, "duration", { value: 22, configurable: true });
    fireEvent.loadedMetadata(media);
    const toggle = card.querySelector("button")!;
    await act(async () => fireEvent.click(toggle));
    fireEvent.change(card.querySelector('input[type="range"]')!, { target: { value: "8" } });
    expect(media.currentTime).toBe(8);
    fireEvent.click(toggle);
    expect(card.getAttribute("data-state")).toBe("paused");
    expect(media.currentTime).toBe(8);
    await act(async () => fireEvent.click(toggle));
    expect(card.getAttribute("data-state")).toBe("playing");
    expect(media.currentTime).toBe(8);
  });

  it("keeps keyboard seeking in the current mobile slide", async () => {
    wide = false;
    clips = [...clips, { ...clips[0]!, id: "b", creator: { name: "B" } }];
    renderVibe();
    const slide = screen.getByRole("group", { name: "1 of 2" });
    const media = slide.querySelector("video")!;
    Object.defineProperty(media, "duration", { value: 10, configurable: true });
    fireEvent.loadedMetadata(media);
    await act(async () => fireEvent.click(slide.querySelector("button")!));
    const seek = screen.getByRole("slider");
    for (const key of ["ArrowRight", "ArrowLeft"]) {
      expect(fireEvent.keyDown(seek, { key })).toBe(true);
      expect(screen.getByRole("group", { name: "1 of 2" })).toBe(slide);
    }
  });

  it("restores the poster when the viewer cancels before the first frame", async () => {
    const reject = pendingPlay();
    const { container } = renderVibe();
    const card = container.querySelector("ul > li")!;
    const toggle = card.querySelector("button")!;
    fireEvent.click(toggle);
    expect(card.getAttribute("data-state")).toBe("loading");
    fireEvent.click(toggle);
    await act(async () => reject(new DOMException("cancelled", "AbortError")));
    expect(card.getAttribute("data-state")).toBe("default");
    expect(card.querySelector('[type="range"]')).toBeNull();
    expect(play).toHaveBeenCalledOnce();
  });

  it("keeps seeking unavailable until a finite duration arrives", async () => {
    const { container } = renderVibe();
    const card = container.querySelector("ul > li")!;
    const media = card.querySelector("video")!;
    Object.defineProperty(media, "duration", { value: Infinity, configurable: true });
    fireEvent.durationChange(media);
    await act(async () => fireEvent.click(card.querySelector("button")!));
    const seek = card.querySelector<HTMLInputElement>('input[type="range"]')!;
    expect(seek.disabled).toBe(true);
    expect(seek.getAttribute("aria-valuetext")).toBe("0:00 / 0:00");
    Object.defineProperty(media, "duration", { value: 22, configurable: true });
    fireEvent.durationChange(media);
    expect(seek.disabled).toBe(false);
    expect(seek.max).toBe("22");
  });

  it("returns to the poster after a media error and can play again", async () => {
    const { container } = renderVibe();
    const card = container.querySelector("ul > li")!;
    const media = card.querySelector("video")!;
    const toggle = card.querySelector("button")!;
    await act(async () => fireEvent.click(toggle));
    fireEvent.error(media);
    expect(card.getAttribute("data-state")).toBe("default");
    expect(media.muted).toBe(true);
    expect(card.querySelector('[type="range"]')).toBeNull();
    await act(async () => fireEvent.click(toggle));
    expect(card.getAttribute("data-state")).toBe("playing");
  });

  describe("when sound is denied", () => {
    beforeEach(() => {
      play.mockRejectedValueOnce(
        new DOMException("sound denied", "NotAllowedError"),
      );
    });

    describe("and the muted retry succeeds", () => {
      it("should retry only the current audible attempt, muted", async () => {
        const { container } = renderVibe();
        const card = container.querySelector("ul > li")!;
        await act(async () => fireEvent.click(card.querySelector("button")!));
        expect(play).toHaveBeenCalledTimes(2);
        expect(card.querySelector("video")?.muted).toBe(true);
        expect(
          card.querySelector("[aria-pressed]")?.getAttribute("aria-pressed"),
        ).toBe("true");
      });
    });

    describe("and the muted retry also fails", () => {
      beforeEach(() => {
        play.mockRejectedValueOnce(new Error("codec failed"));
      });

      it("should stop the current attempt", async () => {
        const { container } = renderVibe();
        const card = container.querySelector("ul > li")!;
        await act(async () => fireEvent.click(card.querySelector("button")!));
        expect(play).toHaveBeenCalledTimes(2);
        expect(
          card.querySelector("[aria-pressed]")?.getAttribute("aria-pressed"),
        ).toBe("false");
      });
    });
  });

  describe("when an obsolete attempt is rejected after newer clicks", () => {
    let rejectPlay: (reason: unknown) => void;

    beforeEach(() => {
      rejectPlay = pendingPlay();
    });

    it("should not let the rejection restart or stop the newer attempt", async () => {
      const { container } = renderVibe();
      const button = container.querySelector("ul > li button")!;
      fireEvent.click(button);
      fireEvent.click(button);
      fireEvent.click(button);
      await act(async () => {
        rejectPlay(new DOMException("old denial", "NotAllowedError"));
      });
      expect(play).toHaveBeenCalledTimes(2);
      expect(button.getAttribute("aria-pressed")).toBe("true");
    });
  });

  describe("when an audible attempt is aborted", () => {
    beforeEach(() => {
      play.mockRejectedValueOnce(new DOMException("abort", "AbortError"));
    });

    it("should never retry it", async () => {
      const { container } = renderVibe();
      await act(async () =>
        fireEvent.click(container.querySelector("ul > li button")!),
      );
      expect(play).toHaveBeenCalledOnce();
    });
  });

  it("shows the loading state until the requested playback starts", async () => {
    let finish!: () => void;
    play.mockReturnValueOnce(
      new Promise<void>((resolve) => {
        finish = resolve;
      }),
    );
    const { container } = renderVibe();
    const card = container.querySelector("ul > li")!;
    fireEvent.click(card.querySelector("button")!);
    expect(card.getAttribute("data-state")).toBe("loading");
    expect(card.querySelector('[role="progressbar"]')).toBeTruthy();
    await act(async () => {
      finish();
    });
    expect(card.getAttribute("data-state")).toBe("playing");
    fireEvent.waiting(card.querySelector("video")!);
    expect(card.getAttribute("data-state")).toBe("loading");
    fireEvent.playing(card.querySelector("video")!);
    expect(card.getAttribute("data-state")).toBe("playing");
  });

  describe("when the clips unmount with playback pending", () => {
    let rejectPlay: (reason: unknown) => void;

    beforeEach(() => {
      rejectPlay = pendingPlay();
    });

    it("should invalidate the pending playback", async () => {
      const { container, unmount } = renderVibe();
      fireEvent.click(container.querySelector("ul > li button")!);
      pause.mockClear();
      unmount();
      expect(pause).toHaveBeenCalled();
      await act(async () => {
        rejectPlay(new DOMException("late denial", "NotAllowedError"));
      });
      expect(play).toHaveBeenCalledOnce();
    });
  });

  describe("when the layout changes from wide to narrow", () => {
    it("should load metadata only for the visible layout and active carousel slide", () => {
      const { container } = renderVibe();
      expect(container.querySelector("ul > li video[src]")).toBeTruthy();
      act(() => {
        wide = false;
        mediaListeners.get("(min-width: 991px)")?.();
      });
      expect(container.querySelector("ul > li video[src]")).toBeNull();
      expect(screen.getByRole("group", { name: "1 of 1" }).querySelector("video[src]")).toBeTruthy();
      for (const video of container.querySelectorAll("video:not([src])"))
        expect(video.getAttribute("preload")).toBe("none");
    });
  });
});

describe("ComeHangOut", () => {
  describe("when the visitor is on an Android phone", () => {
    let anchor: HTMLElement;

    beforeEach(() => {
      const { store } = downloadActions(
        { kind: "mobile", os: "android" },
        "+438K",
      );
      render(<ComeHangOut title="Come" store={store} />);
      anchor = screen.getByRole("link");
    });

    it("should link to the Play Store", () => {
      expect(anchor.getAttribute("href")).toContain("play.google.com");
      expect(anchor).toBe(screen.getByRole("link", { name: "Download on Google Play" }));
    });

    it("should not offer a desktop installer action", () => {
      expect(document.querySelector('a[href$=".exe"]')).toBeNull();
    });
  });
});
