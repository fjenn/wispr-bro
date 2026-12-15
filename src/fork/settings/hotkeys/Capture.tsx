// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { listen } from "@tauri-apps/api/event";
import { commands as handyCommands } from "@/bindings";
import {
  commands as forkCommands,
  type LinuxShortcutsStatus,
} from "../../bindings";
import { FORK_NAMESPACE } from "../../i18n";
import { Button } from "../../ui";
import { useForkSettings } from "../useForkSettings";
import { compositorCliCommand, isLinuxPlatform } from "./model";

interface HandyKeysEvent {
  modifiers: string[];
  key: string | null;
  is_key_down: boolean;
  hotkey_string: string;
}

interface CaptureProps {
  actionId: string;
  onDone: (chord: string | null) => void;
}

export type CaptureError = "secure" | "failed";

interface KeyRecorderOptions {
  actionId: string;
  enabled?: boolean;
  /** The keys held right now ("" when none), for live key caps. */
  onLive?: (chord: string) => void;
  /** A finished press: the keys that were down when it ended. */
  onChord: (chord: string) => void;
  /** Esc (as a page key) ends the recorder. */
  onEscape: () => void;
}

function domKeyName(event: KeyboardEvent): string | null {
  const { code } = event;
  if (/^Key([A-Z])$/.test(code)) return code.slice(3).toLowerCase();
  if (/^Digit([0-9])$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-2])$/.test(code)) return code.toLowerCase();
  const map: Record<string, string> = {
    Space: "space",
    Enter: "return",
    Tab: "tab",
    Backspace: "backspace",
    Delete: "delete",
    Home: "home",
    End: "end",
    PageUp: "pageup",
    PageDown: "pagedown",
    ArrowLeft: "left",
    ArrowRight: "right",
    ArrowUp: "up",
    ArrowDown: "down",
    Minus: "-",
    Equal: "=",
    BracketLeft: "[",
    BracketRight: "]",
    Backslash: "\\",
    Semicolon: ";",
    Quote: "'",
    Comma: ",",
    Period: ".",
    Slash: "/",
    Backquote: "`",
  };
  return map[code] ?? null;
}

function isDomModifier(code: string): boolean {
  return /^(Control|Alt|Shift|Meta)(Left|Right)$/.test(code);
}

function domModifiers(event: KeyboardEvent): string[] {
  const mods: string[] = [];
  if (event.ctrlKey) mods.push("ctrl");
  if (event.altKey) mods.push("option");
  if (event.shiftKey) mods.push("shift");
  if (event.metaKey) mods.push("command");
  return mods;
}

function isTabFocusNavigation(event: KeyboardEvent): boolean {
  return (
    event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey
  );
}

/**
 * Handy's key recorder (`startHandyKeysRecording`) while mounted: each
 * finished press, modifier-only presses included, reaches `onChord`.
 * Falls back to DOM keydown/keyup events when native recording is unavailable
 * (e.g. Linux without `/dev/input` access).
 */
export function useKeyRecorder({
  actionId,
  enabled = true,
  onLive,
  onChord,
  onEscape,
}: KeyRecorderOptions): { ready: boolean; error: CaptureError | null } {
  const [error, setError] = useState<CaptureError | null>(null);
  const [ready, setReady] = useState(false);
  const callbacks = useRef({ onLive, onChord, onEscape });
  callbacks.current = { onLive, onChord, onEscape };

  useEffect(() => {
    let disposed = false;
    let keyed = "";
    let modifierOnly = "";
    let unlisten: (() => void) | undefined;
    let usingDomFallback = false;
    let domKeyed = "";
    let domModOnly = "";

    if (!enabled) {
      setReady(false);
      setError(null);
      return;
    }

    const finish = (chord: string) => {
      keyed = "";
      modifierOnly = "";
      domKeyed = "";
      domModOnly = "";
      callbacks.current.onLive?.("");
      callbacks.current.onChord(chord);
    };
    const pending = listen<HandyKeysEvent>("handy-keys-event", (event) => {
      const activeElement = document.activeElement;
      if (
        usingDomFallback ||
        !(activeElement instanceof Element) ||
        activeElement.closest("[data-key-recorder-field]") === null
      ) {
        return;
      }
      const { hotkey_string, is_key_down, key, modifiers } = event.payload;
      if (is_key_down && hotkey_string) {
        if (key) keyed = hotkey_string;
        else if (!keyed) modifierOnly = hotkey_string;
        callbacks.current.onLive?.(hotkey_string);
      } else if (!is_key_down && key) {
        const chord = keyed || hotkey_string;
        if (chord) finish(chord);
      } else if (!is_key_down && !key && !modifiers.length && !keyed) {
        if (modifierOnly) finish(modifierOnly);
      }
    });
    void pending.then((off) => {
      if (disposed) off();
      else unlisten = off;
    });

    const onKeyDown = (event: KeyboardEvent) => {
      const recorderFocused =
        event.target instanceof Element &&
        event.target.closest("[data-key-recorder-field]") !== null;
      if (event.key === "Escape") {
        if (usingDomFallback && !recorderFocused) return;
        event.preventDefault();
        event.stopPropagation();
        callbacks.current.onEscape();
        return;
      }
      if (!usingDomFallback || event.repeat || !recorderFocused) return;
      if (isTabFocusNavigation(event)) return;
      const mods = domModifiers(event);
      const navigationalKey =
        ["Enter", " "].includes(event.key) && mods.length === 0;
      if (!navigationalKey) {
        event.preventDefault();
        event.stopPropagation();
      }
      if (isDomModifier(event.code)) {
        const chord = mods.join("+");
        if (chord && !domKeyed) domModOnly = chord;
        if (chord) callbacks.current.onLive?.(chord);
      } else {
        const key = domKeyName(event);
        if (!key) return;
        const chord = [...mods, key].join("+");
        domKeyed = chord;
        callbacks.current.onLive?.(chord);
      }
    };

    const onKeyUp = (event: KeyboardEvent) => {
      if (!usingDomFallback) return;
      if (isTabFocusNavigation(event) && !domKeyed) return;
      const recorderFocused =
        event.target instanceof Element &&
        event.target.closest("[data-key-recorder-field]") !== null;
      if (!recorderFocused && !domKeyed) return;
      const mods = domModifiers(event);
      const navigationalKey =
        ["Enter", " "].includes(event.key) && mods.length === 0;
      if (!navigationalKey) {
        event.preventDefault();
        event.stopPropagation();
      }
      if (!isDomModifier(event.code)) {
        if (domKeyed) finish(domKeyed);
      } else if (mods.length === 0 && !domKeyed && domModOnly) {
        finish(domModOnly);
      } else {
        callbacks.current.onLive?.(mods.join("+"));
      }
    };

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);

    void (async () => {
      try {
        const secure = await handyCommands.getSecureInputStatus();
        if (disposed) return;
        if (secure.enabled) {
          setError("secure");
          return;
        }
        const result = await handyCommands.startHandyKeysRecording(
          `fork:${actionId}`,
        );
        if (result.status === "error") {
          if (!disposed) {
            if (String(result.error).includes("secure-input-active")) {
              setError("secure");
            } else {
              usingDomFallback = true;
              setReady(true);
            }
          }
          return;
        }
        if (!disposed) setReady(true);
      } catch (cause) {
        if (!disposed) {
          if (String(cause).includes("secure-input-active")) {
            setError("secure");
          } else {
            usingDomFallback = true;
            setReady(true);
          }
        }
      }
    })();

    return () => {
      disposed = true;
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      unlisten?.();
      void handyCommands.stopHandyKeysRecording().catch(() => undefined);
    };
  }, [actionId, enabled]);

  return { ready, error };
}

export function useLinuxShortcutsStatus(): LinuxShortcutsStatus | null {
  const { settings } = useForkSettings();
  const [linuxStatus, setLinuxStatus] = useState<LinuxShortcutsStatus | null>(
    null,
  );

  useEffect(() => {
    if (!isLinuxPlatform()) return;
    let live = true;
    void forkCommands
      .forkLinuxShortcutsStatus()
      .then((result) => {
        if (live && result.status === "ok") setLinuxStatus(result.data);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [settings?.shortcuts_mode, settings?.hotkeys]);

  return linuxStatus;
}

export function CompositorCliCopy({
  actionId,
  compositor,
  onClose,
  closeLabel,
}: {
  actionId: string;
  compositor: string;
  onClose?: () => void;
  closeLabel?: string;
}) {
  const { t } = useTranslation(FORK_NAMESPACE);
  const [copied, setCopied] = useState(false);
  const cliInfo = compositorCliCommand(compositor, actionId);
  const compositorName =
    compositor === "hyprland"
      ? "Hyprland"
      : compositor === "sway"
        ? "Sway"
        : compositor === "gnome"
          ? "GNOME"
          : compositor === "kde"
            ? "KDE Plasma"
            : "Linux";

  const copyText = (text: string) => {
    void navigator.clipboard.writeText(text).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    });
  };

  return (
    <div
      className="flex flex-col gap-2.5 rounded-(--wb-radius-sm) border border-(--wb-line) bg-(--wb-surface-tint) p-3"
      data-testid="wb-compositor-cli-copy"
    >
      <p className="text-[13px] font-medium text-(--wb-ink)">
        {t("settingsModal.hotkeys.capture.compositorCliTitle", {
          compositor: compositorName,
        })}
      </p>
      {cliInfo ? (
        <>
          <p className="text-[12px] leading-[17px] text-(--wb-ink-2)">
            {t("settingsModal.hotkeys.capture.compositorCliHelp")}
          </p>
          <code className="overflow-x-auto rounded-(--wb-radius-sm) border border-(--wb-line) bg-(--wb-surface) px-2.5 py-2 font-mono text-[12px] text-(--wb-ink) select-all">
            {cliInfo.command}
          </code>
          <div className="flex items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              onClick={() => copyText(cliInfo.command)}
              data-testid="wb-compositor-cli-copy-btn"
            >
              {copied
                ? t("settingsModal.hotkeys.capture.copiedCommand")
                : t("settingsModal.hotkeys.capture.copyCommand")}
            </Button>
            {onClose && (
              <Button variant="ghost" size="sm" onClick={onClose}>
                {closeLabel ?? t("settingsModal.hotkeys.capture.close")}
              </Button>
            )}
          </div>
        </>
      ) : (
        <>
          <p className="text-[12px] leading-[17px] text-(--wb-ink-2)">
            {t("settingsModal.hotkeys.capture.compositorCliUnsupported")}
          </p>
          {onClose && (
            <div>
              <Button variant="ghost" size="sm" onClick={onClose}>
                {closeLabel ?? t("settingsModal.hotkeys.capture.close")}
              </Button>
            </div>
          )}
        </>
      )}
    </div>
  );
}

export function Capture({ actionId, onDone }: CaptureProps) {
  const { t } = useTranslation(FORK_NAMESPACE);
  const { settings } = useForkSettings();
  const linux = isLinuxPlatform();
  const linuxStatus = useLinuxShortcutsStatus();
  const compositorCliMode =
    linux &&
    (settings?.shortcuts_mode === "compositor_cli" ||
      linuxStatus?.active_backend === "compositor_cli");
  const recordingEnabled =
    !compositorCliMode && (!linux || settings?.shortcuts_mode !== undefined);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const recorderRef = useRef<HTMLDivElement>(null);
  const done = useRef(false);
  const finish = (chord: string | null) => {
    if (done.current) return;
    done.current = true;
    if (chord && linux) {
      void forkCommands
        .forkRebindLinuxShortcuts(actionId, chord, false)
        .catch(() => undefined);
    }
    onDone(chord);
  };
  const { ready, error } = useKeyRecorder({
    actionId,
    enabled: recordingEnabled,
    onChord: finish,
    onEscape: () => finish(null),
  });
  useEffect(() => {
    recorderRef.current?.focus();
  }, []);

  if (compositorCliMode) {
    return (
      <CompositorCliCopy
        actionId={actionId}
        compositor={linuxStatus?.compositor ?? "linux"}
        onClose={() => finish(null)}
      />
    );
  }

  return (
    <div
      className="flex flex-col items-start gap-2"
      data-testid="wb-hotkey-capture"
      data-ready={ready || undefined}
    >
      <span role="status" className="sr-only">
        {ready
          ? t("settingsModal.hotkeys.capture.listeningHelp")
          : t("settingsModal.hotkeys.capture.starting")}
      </span>
      {linuxStatus?.active_backend === "portal" && (
        <p className="text-[12px] leading-[17px] text-(--wb-ink-2)">
          {t("settingsModal.hotkeys.capture.portalHint")}
        </p>
      )}
      {error && (
        <p
          role="alert"
          className="text-[13px] leading-[18px] text-(--wb-danger)"
          data-testid="wb-hotkey-capture-error"
        >
          {t(`settingsModal.hotkeys.capture.${error}`)}
        </p>
      )}
      <div
        ref={recorderRef}
        tabIndex={0}
        role="group"
        aria-label={t("settingsModal.hotkeys.capture.listening")}
        data-key-recorder-field
        className="rounded-(--wb-radius-sm) border border-(--wb-line) px-3 py-2 text-[13px] text-(--wb-ink-2)"
      >
        {t("settingsModal.hotkeys.capture.listeningHelp")}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button
          ref={cancelRef}
          variant="ghost"
          size="sm"
          data-testid="wb-hotkey-capture-cancel"
          onClick={() => finish(null)}
        >
          {error
            ? t("settingsModal.hotkeys.capture.close")
            : t("settingsModal.hotkeys.capture.cancel")}
        </Button>
        {linuxStatus?.active_backend === "portal" && (
          <Button
            variant="outline"
            size="sm"
            onClick={() =>
              void forkCommands
                .forkRebindLinuxShortcuts(actionId, "", true)
                .catch(() => undefined)
            }
            data-testid="wb-hotkey-capture-portal-configure"
          >
            {t("settingsModal.hotkeys.capture.portalConfigure")}
          </Button>
        )}
      </div>
    </div>
  );
}
