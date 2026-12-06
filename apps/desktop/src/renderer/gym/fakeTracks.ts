import type { Track } from "livekit-client";

/**
 * Video for the gym's call stage without LiveKit: a canvas stream wrapped in the two methods the
 * stage uses (`attach` and `detach`), so a shared screen and cameras render real frames.
 */
function canvasTrack(
  width: number,
  height: number,
  draw: (g: CanvasRenderingContext2D, w: number, h: number) => void,
): Track {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  draw(canvas.getContext("2d")!, width, height);
  const stream = canvas.captureStream(1);
  const attached = new Set<HTMLMediaElement>();
  const fake = {
    isMuted: false,
    attach(element: HTMLMediaElement) {
      element.srcObject = stream;
      attached.add(element);
      void element.play().catch(() => {});
      return element;
    },
    detach(element?: HTMLMediaElement) {
      const gone = element ? [element] : [...attached];
      for (const e of gone) {
        e.srcObject = null;
        attached.delete(e);
      }
      return gone;
    },
  };
  return fake as unknown as Track;
}

/** A shared game window, 16:9, like the one shared in the call that prompted the stage's layout fix. */
export function gymScreenTrack(): Track {
  return canvasTrack(1280, 720, (g, w, h) => {
    const sky = g.createLinearGradient(0, 0, 0, h);
    sky.addColorStop(0, "#1d3557");
    sky.addColorStop(1, "#457b9d");
    g.fillStyle = sky;
    g.fillRect(0, 0, w, h);
    g.fillStyle = "#2a9d8f";
    g.fillRect(0, h * 0.72, w, h * 0.28);
    g.fillStyle = "#e9c46a";
    for (let i = 0; i < 9; i++) g.fillRect(80 + i * 130, h * 0.72 - 40 - (i % 3) * 30, 70, 40 + (i % 3) * 30);
    g.fillStyle = "#f4f1de";
    g.font = "700 44px 'Atkinson Hyperlegible Next', sans-serif";
    g.fillText("Reef Runner, level 3", 48, 80);
    g.font = "400 22px 'Atkinson Hyperlegible Next', sans-serif";
    g.fillText("Synthetic screen", 48, 116);
  });
}

/** A camera: a face-colored disc with initials. */
export function gymCameraTrack(initials: string, hue: number): Track {
  return canvasTrack(640, 400, (g, w, h) => {
    g.fillStyle = `hsl(${hue} 25% 22%)`;
    g.fillRect(0, 0, w, h);
    g.fillStyle = `hsl(${hue} 30% 38%)`;
    g.beginPath();
    g.arc(w / 2, h / 2, 92, 0, Math.PI * 2);
    g.fill();
    g.fillStyle = "#ebecee";
    g.font = "700 72px 'Atkinson Hyperlegible Next', sans-serif";
    g.textAlign = "center";
    g.textBaseline = "middle";
    g.fillText(initials, w / 2, h / 2);
  });
}
