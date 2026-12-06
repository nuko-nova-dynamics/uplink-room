import "../../components/calls.css";
import { useState } from "react";
import { Field, FieldLabel } from "@ui-sdk/react/field";
import { SegmentedControl, SegmentedControlItem } from "@ui-sdk/react/segmented-control";
import { PickOne, PickOneItem } from "../../components/PickOne";
import { Toggle } from "@ui-sdk/react/toggle";
import { api } from "../../lib/api";
import { deviceFor, useCameraPreview, useDevices, useSavedDevice } from "../../lib/devices";
import { CameraPicture, DevicePicker, MicLevel, SpeakerTest } from "../../components/Devices";
import { useCall } from "../../lib/call";
import { fakeMedia } from "../../lib/desktop";
import { aboveLimit } from "../../components/CallQuality";
import {
  CALL_QUALITY_LIMITS,
  CAMERA_QUALITIES,
  cameraAllowed,
  effectiveCamera,
  LIMIT_LABEL,
  type CallQualityLimit,
  type CameraQuality,
} from "../../lib/callQuality";
import { useAct, useRoomQuery, useSession } from "../../lib/session";

const LIMIT_HINT: Record<CallQualityLimit, string> = {
  standard: "Voice: Standard (48 kbps). Screen share: Sharp (1080p, 15 fps). Camera: 720p.",
  high: "Voice: up to High (96 kbps). Screen share: up to Balanced (1080p, 30 fps) or Smooth (720p, 60 fps).",
  none: "No limit: Music voice (128 kbps, stereo), Smooth HD (1080p, 60 fps) and Source screen shares, up to 4K at 30 or 60 fps.",
};

/**
 * Call settings (issue #87): this computer's microphone, speaker and camera (docs/devices.md) and
 * the camera's quality, and for the team the highest call quality it allows. LiveKit Cloud bills by
 * bandwidth, so admins can cap every channel's voice quality and the screen share choices.
 */
export function Calls() {
  const session = useSession();
  const call = useCall();
  const settings = useRoomQuery(api.teams.settings, {});
  const setLimit = useAct(api.teams.setCallQualityLimit, { success: "Saved." });
  const limit = settings?.callQualityLimit ?? "none";
  const camera = effectiveCamera(call.cameraQuality, limit);
  const cameraAbove = CAMERA_QUALITIES.filter((q) => !cameraAllowed(q, limit));
  return (
    <div className="calls-settings">
      <div className="pane-title">
        <h2>Calls</h2>
      </div>
      <div className="panel">
        <Devices />
        <div className="panel-section">
          <div className="settings-copy">
            <span className="label" id="camera-quality-label">
              Camera quality
            </span>
            <SegmentedControl
              className="seg"
              aria-labelledby="camera-quality-label"
              style={{ alignSelf: "flex-start" }}
              value={camera}
              onValueChange={(quality) => {
                if (quality) void call.setCameraQuality(quality as CameraQuality);
              }}
            >
              {CAMERA_QUALITIES.map((quality) => (
                <SegmentedControlItem
                  key={quality}
                  value={quality}
                  disabled={!cameraAllowed(quality, limit)}
                >
                  <span className="call-quality-label">{quality}</span>
                </SegmentedControlItem>
              ))}
            </SegmentedControl>
            <span className="hint">
              Your camera on this computer, at 30 fps. 1080p sends about twice as much as 720p.
            </span>
            {cameraAbove.length ? (
              <span className="hint">{aboveLimit(cameraAbove, limit)}</span>
            ) : null}
          </div>
        </div>
        <div className="panel-section">
          <div className="settings-copy">
            <span className="label" id="limit-label">
              Highest call quality allowed
            </span>
            <PickOne<CallQualityLimit>
              className="seg"
              aria-labelledby="limit-label"
              style={{ alignSelf: "flex-start" }}
              value={limit}
              onPick={(value) => void setLimit({ limit: value })}
            >
              {CALL_QUALITY_LIMITS.map((value) => (
                <PickOneItem key={value} value={value} disabled={!session.isAdmin || !settings}>
                  <span className="call-quality-label">{LIMIT_LABEL[value]}</span>
                </PickOneItem>
              ))}
            </PickOne>
            <span className="hint">{LIMIT_HINT[limit]}</span>
            <span className="hint">
              Applies to the whole team to control LiveKit Cloud bandwidth costs. Active shares and
              cameras above a new limit adjust immediately.
            </span>
            {session.isAdmin ? null : <span className="hint">Only admins can change this.</span>}
          </div>
        </div>
      </div>
    </div>
  );
}

/**
 * This computer's devices, used by every call and switched at once in one. The microphone's meter
 * and the camera's preview open the device only when asked (or show the call's own while you're
 * in one), so opening Settings never turns on the microphone or camera by itself.
 */
function Devices() {
  const call = useCall();
  const inCall = call.status !== "idle";
  const [testing, setTesting] = useState(false);
  const [previewing, setPreviewing] = useState(false);
  const { devices: mics } = useDevices("audioinput");
  const [micChoice] = useSavedDevice("audioinput");
  const { devices: cameras } = useDevices("videoinput");
  const [cameraChoice] = useSavedDevice("videoinput");
  const micSource = inCall
    ? call.micTrack
    : testing
      ? deviceFor("audioinput", mics, micChoice).id
      : null;
  const preview = useCameraPreview({
    deviceId: deviceFor("videoinput", cameras, cameraChoice).id,
    width: 1280,
    height: 720,
    enabled: previewing && !call.camera,
  });
  return (
    <div className="panel-section">
      <Field className="device-row">
        <FieldLabel className="label">Microphone</FieldLabel>
        <DevicePicker kind="audioinput" id="settings-mic" />
        <div className="device-row-actions calls-mic-test">
          {inCall ? (
            <span className="hint">Showing active call microphone.</span>
          ) : (
            <Toggle className="btn" pressed={testing} onPressedChange={setTesting}>
              {testing ? "Stop testing" : "Test microphone"}
            </Toggle>
          )}
          {inCall || testing ? (
            <MicLevel source={micSource} label="Your microphone's level" />
          ) : null}
        </div>
      </Field>
      <Field className="device-row">
        <FieldLabel className="label">Speaker</FieldLabel>
        <DevicePicker kind="audiooutput" id="settings-speaker" />
        <div className="device-row-actions">
          <SpeakerTest compact={false} />
        </div>
      </Field>
      <Field className="device-row">
        <FieldLabel className="label">Camera</FieldLabel>
        <DevicePicker kind="videoinput" id="settings-camera" />
        {previewing || call.camera ? (
          <div className="camera-frame">
            {call.camera && call.selfCamera ? (
              <CameraPicture track={call.selfCamera} mirror={!fakeMedia} />
            ) : (
              <CameraPicture stream={preview.stream} mirror={!fakeMedia} />
            )}
            {preview.error ? <span className="camera-frame-note">{preview.error}</span> : null}
          </div>
        ) : null}
        <div className="device-row-actions">
          {call.camera ? (
            <span className="hint">Camera is active in call.</span>
          ) : (
            <Toggle className="btn" pressed={previewing} onPressedChange={setPreviewing}>
              {previewing ? "Stop preview" : "Preview camera"}
            </Toggle>
          )}
        </div>
      </Field>
      <div className="settings-copy">
        <span className="hint">Saved on this computer. Changes apply to active calls immediately.</span>
      </div>
    </div>
  );
}
