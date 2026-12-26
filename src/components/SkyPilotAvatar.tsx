import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { sakura } from "@personaai/avatar";
import { PersonaAvatar } from "@personaai/avatar/react";
import type { Avatar, AvatarState } from "@personaai/avatar";
import type { AgentActivity } from "../types";

type SakuraEmotion = "neutral" | "happy" | "thinking" | "surprised" | "shy" | "sad";

interface SkyPilotAvatarProps {
  activity: AgentActivity;
  size?: number;
  volume?: number;
}

type AvatarEventPayload =
  | { type: "emotion"; emotion: SakuraEmotion }
  | { type: "reaction"; reaction: string }
  | { type: "transcript"; text: string };

const ALLOWED_EMOTIONS = new Set<SakuraEmotion>([
  "neutral",
  "happy",
  "thinking",
  "surprised",
  "shy",
  "sad",
]);

const ALLOWED_REACTIONS = new Set([
  "blink",
  "wave",
  "thumbs_up",
  "think",
  "bow",
  "nod",
]);

function mapActivity(activity: AgentActivity): {
  state: AvatarState;
  emotion: SakuraEmotion;
} {
  switch (activity) {
    case "listening":
      return { state: "listening", emotion: "neutral" };
    case "working":
      return { state: "thinking", emotion: "thinking" };
    case "speaking":
      return { state: "speaking", emotion: "happy" };
    case "paused":
    case "stopped":
      return { state: "idle", emotion: "sad" };
    case "idle":
    default:
      return { state: "idle", emotion: "neutral" };
  }
}

export function SkyPilotAvatar({
  activity,
  size = 76,
  volume,
}: SkyPilotAvatarProps) {
  const avatarRef = useRef<Avatar | null>(null);
  const { state, emotion: activityEmotion } = mapActivity(activity);
  const [overrideEmotion, setOverrideEmotion] = useState<SakuraEmotion | null>(
    null,
  );
  const prevActivityRef = useRef<AgentActivity>(activity);

  // Only reset a model-chosen emotion when `activity` actually transitions.
  useEffect(() => {
    if (prevActivityRef.current !== activity) {
      prevActivityRef.current = activity;
      setOverrideEmotion(null);
      if (activity !== "speaking") {
        avatarRef.current?.feedVolume(0);
      }
    }
  }, [activity]);

  // Direct real-time AI voice playback volume -> Sakura mouth lip-sync (~30 Hz).
  useEffect(() => {
    const unlistenVolPromise = listen<number>(
      "skypilot://avatar-volume",
      (event) => {
        const vol = typeof event.payload === "number" ? event.payload : 0;
        avatarRef.current?.feedVolume(Math.max(0, Math.min(1, vol)));
      },
    );
    return () => {
      void unlistenVolPromise.then((fn) => fn());
    };
  }, []);

  useEffect(() => {
    const unlistenPromise = listen<AvatarEventPayload>(
      "skypilot://avatar",
      (event) => {
        const payload = event.payload;
        if (!payload) return;
        if (payload.type === "emotion" && ALLOWED_EMOTIONS.has(payload.emotion)) {
          setOverrideEmotion(payload.emotion);
          avatarRef.current?.setEmotion(payload.emotion);
        } else if (
          payload.type === "reaction" &&
          ALLOWED_REACTIONS.has(payload.reaction)
        ) {
          if (payload.reaction === "blink") {
            avatarRef.current?.blink();
          } else {
            void avatarRef.current?.play(payload.reaction);
          }
        } else if (payload.type === "transcript" && payload.text) {
          avatarRef.current?.feedTranscriptHint(payload.text);
        }
      },
    );
    return () => {
      void unlistenPromise.then((fn) => fn());
    };
  }, []);

  return (
    <div
      className={`skypilot-avatar-frame ${activity}`}
      style={{ width: size, height: size }}
    >
      <div className="skypilot-avatar-crop">
        <PersonaAvatar
          pack={sakura}
          state={state}
          emotion={overrideEmotion ?? activityEmotion}
          volume={activity === "speaking" ? volume : undefined}
          size={size}
          autoBlink={true}
          mouseTracking={false}
          background="transparent"
          label="SkyPilot"
          onReady={(avatar) => {
            avatarRef.current = avatar;
          }}
        />
      </div>
    </div>
  );
}
