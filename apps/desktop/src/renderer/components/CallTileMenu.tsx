/**
 * What you hear and see of one person in a call, for you alone: how loud their voice and their
 * screen's sound play (0 to 200%, as Discord allows), muting either for yourself, and the layer
 * their camera or screen comes in at. Right-click their tile, or press the button that shows on it.
 * The same volumes and mutes are on each person's row in the call's people list, so someone with
 * no camera on, or muted for you before their camera went off, is always within reach.
 */
import type { HTMLAttributes, ReactNode } from "react";
import {
  Menu,
  MenuCheckboxItem,
  MenuContent,
  MenuContextTrigger,
  MenuGroup,
  MenuGroupLabel,
  MenuItem,
  MenuItemIndicator,
  MenuRadioGroup,
  MenuRadioItem,
  MenuSeparator,
  MenuTrigger,
} from "@ui-sdk/react/menu";
import {
  Slider,
  SliderControl,
  SliderIndicator,
  SliderThumb,
  SliderTrack,
  SliderValue,
} from "@ui-sdk/react/slider";
import { useCall, type AudioSource, type VideoView, type Volume } from "../lib/call";
import { MAX_LEVEL, videoKey, volumeOf } from "../lib/callVolume";
import { Icon } from "./Icon";
import { Tip } from "./Tip";

type Who = { memberId: string; name: string };

/**
 * Where a tile goes on this viewer's stage (lib/stageLayout.ts): pinned as the big one, and for a
 * camera, a place left or right in the strip. The keyboard's way to what dragging does.
 */
export type TileLayout = {
  pinned: boolean;
  onPin: () => void;
  move?: { left: boolean; right: boolean; onMove: (delta: -1 | 1) => void } | undefined;
};

/** Pin or unpin, and move left or right, at the top of a tile's menu. */
function LayoutItems({ layout }: { layout: TileLayout }) {
  return (
    <>
      <MenuItem onSelect={layout.onPin}>
        <Icon name="pushpin" />
        <span className="grow">{layout.pinned ? "Unpin" : "Pin"}</span>
      </MenuItem>
      {layout.move ? (
        <>
          <MenuItem disabled={!layout.move.left} onSelect={() => layout.move?.onMove(-1)}>
            <Icon name="chevron-left" />
            <span className="grow">Move left</span>
          </MenuItem>
          <MenuItem disabled={!layout.move.right} onSelect={() => layout.move?.onMove(1)}>
            <Icon name="chevron" />
            <span className="grow">Move right</span>
          </MenuItem>
        </>
      ) : null}
    </>
  );
}

/** A volume from silent to 200%, with 100% (as sent) marked on the track. */
export function VolumeSlider({
  label,
  volume,
  onChange,
}: {
  label: string;
  volume: Volume;
  onChange: (volume: Volume) => void;
}) {
  return (
    <div className="volume-row" data-muted={volume.muted || volume.level === 0 || undefined}>
      <Slider
        value={volume.muted ? 0 : volume.level}
        min={0}
        max={MAX_LEVEL}
        step={0.05}
        largeStep={0.25}
        format={{ style: "percent", maximumFractionDigits: 0 }}
        onValueChange={(level) => onChange({ level: level as number, muted: false })}
      >
        <div className="volume-head">
          <span className="volume-label">{label}</span>
          <SliderValue className="volume-value" />
        </div>
        <SliderControl>
          <SliderTrack>
            <span className="volume-full" aria-hidden="true" />
            <SliderIndicator />
            <SliderThumb aria-label={label} />
          </SliderTrack>
        </SliderControl>
      </Slider>
    </div>
  );
}

/** The menu's body: volumes, mutes for you, and, on a tile, the video's layer. */
function TileMenuContent({
  who,
  join,
  video,
  sharesScreen,
  layout,
}: {
  who: Who;
  join: string;
  /** None on a person's row: it has no video to choose a layer for. */
  video?: "camera" | "screen" | undefined;
  sharesScreen: boolean;
  layout?: TileLayout | undefined;
}) {
  const call = useCall();
  const volume = volumeOf(call.volumes, who.memberId);
  const set = (source: AudioSource, next: Volume) => call.setVolume(who.memberId, source, next);
  const choices = video ? call.videoChoicesFor(join, video) : [];
  const view = video ? (call.videoViews.get(videoKey(join, video)) ?? "auto") : "auto";
  const first = who.name.split(/\s+/)[0] ?? who.name;
  return (
    <MenuContent
      className="pop call-menu tile-menu"
      aria-label={`${who.name}, for you`}
      collisionPadding={8}
    >
      <div className="pop-title">{who.name}</div>
      {layout ? (
        <>
          <LayoutItems layout={layout} />
          <MenuSeparator />
        </>
      ) : null}
      <div className="tile-menu-volumes">
        <VolumeSlider label="Voice" volume={volume.voice} onChange={(next) => set("voice", next)} />
        {sharesScreen ? (
          <VolumeSlider
            label="Screen sound"
            volume={volume.stream}
            onChange={(next) => set("stream", next)}
          />
        ) : null}
      </div>
      <MenuCheckboxItem
        value="mute-voice"
        checked={volume.voice.muted}
        onCheckedChange={(muted) =>
          set("voice", {
            ...volume.voice,
            muted,
            level: !muted && volume.voice.level === 0 ? 1 : volume.voice.level,
          })
        }
      >
        <MenuItemIndicator keepMounted className="tile-menu-check">
          <Icon name="check" size={14} />
        </MenuItemIndicator>
        <span className="grow">Mute {first} for you</span>
      </MenuCheckboxItem>
      {sharesScreen ? (
        <MenuCheckboxItem
          value="mute-stream"
          checked={volume.stream.muted}
          onCheckedChange={(muted) =>
            set("stream", {
              ...volume.stream,
              muted,
              level: !muted && volume.stream.level === 0 ? 1 : volume.stream.level,
            })
          }
        >
          <MenuItemIndicator keepMounted className="tile-menu-check">
            <Icon name="check" size={14} />
          </MenuItemIndicator>
          <span className="grow">Mute the screen's sound for you</span>
        </MenuCheckboxItem>
      ) : null}
      {choices.length > 1 ? (
        <>
          <MenuSeparator />
          <MenuRadioGroup
            value={view}
            onValueChange={(next) => video && call.setVideoView(join, video, next as VideoView)}
          >
            <MenuGroupLabel className="pop-title">
              {video === "screen" ? "Screen quality" : "Camera quality"}
            </MenuGroupLabel>
            {choices.map((choice) => (
              <MenuRadioItem key={choice.view} value={choice.view} label={choice.label}>
                <MenuItemIndicator keepMounted className="tile-menu-check">
                  <Icon name="check" size={14} />
                </MenuItemIndicator>
                <span className="grow">{choice.label}</span>
              </MenuRadioItem>
            ))}
          </MenuRadioGroup>
        </>
      ) : null}
      <MenuGroup>
        <div className="muted call-menu-note">Only you hear and see these changes.</div>
      </MenuGroup>
    </MenuContent>
  );
}

/**
 * A tile with its menu: right-click (or Shift+F10 on the focused tile) opens it at the pointer, and
 * a remote person's tile has a button that opens it beside the button. A remote person's menu holds
 * their volume and quality; with `layout`, every tile's menu (your own too) pins and moves it.
 */
export function TileWithMenu({
  who,
  join,
  video,
  sharesScreen,
  className,
  children,
  trigger,
  layout,
  title,
  figureProps,
}: {
  who: Who | undefined;
  join: string;
  video: "camera" | "screen";
  sharesScreen: boolean;
  className: string;
  children: ReactNode;
  /** Where the visible button goes: in the tile's corner, or in a screen's tools. */
  trigger: "corner" | "none";
  layout?: TileLayout | undefined;
  /** The menu's title on your own tile, which has no person's name: "Your camera". */
  title?: string;
  /** The tile's own props, such as what drags it. */
  figureProps?: HTMLAttributes<HTMLElement> & Record<`data-${string}`, string>;
}) {
  if (!who && !layout)
    return (
      <figure className={className} {...figureProps}>
        {children}
      </figure>
    );
  return (
    <Menu>
      <MenuContextTrigger
        render={<figure className={className} />}
        tabIndex={0}
        aria-label={who ? `${who.name}: volume and quality` : (title ?? "Tile")}
        {...figureProps}
      >
        {children}
        {who && trigger === "corner" ? <TileMenuButton who={who} /> : null}
      </MenuContextTrigger>
      {who ? (
        <TileMenuContent
          who={who}
          join={join}
          video={video}
          sharesScreen={sharesScreen}
          layout={layout}
        />
      ) : (
        <MenuContent className="pop call-menu tile-menu" aria-label={title} collisionPadding={8}>
          <div className="pop-title">{title}</div>
          <LayoutItems layout={layout!} />
        </MenuContent>
      )}
    </Menu>
  );
}

/**
 * A remote person's row in a call's people list with the same volumes and mutes as their tile.
 * `full`: a tab stop, a button on hover or focus, and right-click. `context`: right-click only, for
 * a row inside another control (the sidebar's Voice list, where each call is a listbox option and
 * may hold no tab stops of its own); the call bar's people list has the full row.
 */
export function PersonRowWithMenu({
  who,
  sharesScreen,
  reach,
  children,
}: {
  who: Who;
  sharesScreen: boolean;
  reach: "full" | "context";
  children: ReactNode;
}) {
  return (
    <Menu>
      <MenuContextTrigger
        render={<li className="call-member has-menu" />}
        {...(reach === "full" ? { tabIndex: 0, "aria-label": `${who.name}: volume` } : {})}
      >
        {children}
        {reach === "full" ? (
          <TileMenuButton who={who} className="call-member-menu" label={`Volume for ${who.name}`} />
        ) : null}
      </MenuContextTrigger>
      <TileMenuContent who={who} join="" sharesScreen={sharesScreen} />
    </Menu>
  );
}

/** The visible way into a tile's or row's menu, for people who don't right-click. */
export function TileMenuButton({
  who,
  className = "tile-menu-btn",
  label = `Volume and quality for ${who.name}`,
}: {
  who: Who;
  className?: string;
  label?: string;
}) {
  return (
    <Tip label={label}>
      <MenuTrigger className={`btn icon ${className}`} aria-label={label}>
        <Icon name="volume" size={14} />
      </MenuTrigger>
    </Tip>
  );
}
