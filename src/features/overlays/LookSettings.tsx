import { Select, Switch } from "@/components/ui";
import { ProSettingRow } from "@/features/license/ProSettingRow";
import type { Color } from "@/ipc/bindings/Color";
import type { ContentFit } from "@/ipc/bindings/ContentFit";
import type { OverlayStyle } from "@/ipc/bindings/OverlayStyle";
import type { ViewSpec } from "@/ipc/bindings/ViewSpec";
import type { OverlayInfo } from "@/ipc/commands";
import { useOverlaysStore } from "@/stores/overlays";
import { ColorField } from "./ColorField";
import { DetailRows } from "./DetailRows";
import { LiveSlider } from "./LiveSlider";

// The engine's own limits (`ulo_core::engine` and `ulo_core::view`).
const MAX_CORNER_RADIUS = 64;
const MAX_BORDER_WIDTH = 16;
const MAX_ZOOM = 1600;
const PAN_RANGE = 1000;

const WHITE: Color = { r: 255, g: 255, b: 255, a: 255 };
const BLACK: Color = { r: 0, g: 0, b: 0, a: 255 };

function sameColor(one: Color, other: Color): boolean {
  return one.r === other.r && one.g === other.g && one.b === other.b && one.a === other.a;
}

const FIT_OPTIONS: ReadonlyArray<{ value: ContentFit; label: string }> = [
  { value: "contain", label: "Show all of it" },
  { value: "cover", label: "Fill, cut the edges" },
  { value: "stretch", label: "Stretch" },
];

/** How an overlay is drawn: corners, border, shadow, background, fit and magnification. */
export function LookSettings({ overlay }: { overlay: OverlayInfo }) {
  const update = useOverlaysStore((store) => store.update);
  const { style, view, aspectLocked } = overlay.config;

  /** The style and the view are replaced whole, so each change starts from the newest one. */
  function newest() {
    const { overlays } = useOverlaysStore.getState();
    return overlays.find((candidate) => candidate.id === overlay.id)?.config ?? overlay.config;
  }
  const changeStyle = (patch: Partial<OverlayStyle>) =>
    update(overlay.id, { style: { ...newest().style, ...patch } });
  const changeView = (patch: Partial<ViewSpec>) =>
    update(overlay.id, { view: { ...newest().view, ...patch } });

  /** A reset for a value that is not at its default, and nothing for one that is. */
  const resetWhen = (changed: boolean, reset: () => void) => (changed ? reset : undefined);

  const zoomed = view.zoomPercent > 100;

  return (
    <>
      <DetailRows title="Look">
        <ProSettingRow
          feature="customization"
          label="Rounded corners"
          onReset={resetWhen(style.cornerRadius > 0, () => void changeStyle({ cornerRadius: 0 }))}
        >
          {() => (
            <LiveSlider
              label="Rounded corners"
              min={0}
              max={MAX_CORNER_RADIUS}
              value={style.cornerRadius}
              unit=" px"
              unitName="pixels"
              onSend={(cornerRadius) => changeStyle({ cornerRadius })}
            />
          )}
        </ProSettingRow>
        <ProSettingRow
          feature="customization"
          label="Border"
          onReset={resetWhen(style.borderWidth > 0, () => void changeStyle({ borderWidth: 0 }))}
        >
          {() => (
            <LiveSlider
              label="Border"
              min={0}
              max={MAX_BORDER_WIDTH}
              value={style.borderWidth}
              unit=" px"
              unitName="pixels"
              onSend={(borderWidth) => changeStyle({ borderWidth })}
            />
          )}
        </ProSettingRow>
        {style.borderWidth > 0 ? (
          <ProSettingRow
            feature="customization"
            label="Border color"
            onReset={resetWhen(
              !sameColor(style.borderColor, WHITE),
              () => void changeStyle({ borderColor: WHITE }),
            )}
          >
            {({ labelId }) => (
              <ColorField
                labelId={labelId}
                value={style.borderColor}
                onSend={(borderColor) => changeStyle({ borderColor })}
              />
            )}
          </ProSettingRow>
        ) : null}
        <ProSettingRow
          feature="customization"
          label="Shadow"
          onReset={resetWhen(style.shadow, () => void changeStyle({ shadow: false }))}
        >
          {({ labelId }) => (
            <Switch
              aria-labelledby={labelId}
              checked={style.shadow}
              onCheckedChange={(shadow) => void changeStyle({ shadow })}
            />
          )}
        </ProSettingRow>
        <ProSettingRow
          feature="customization"
          label="Fit"
          description="What happens when the overlay and its source have different proportions."
          onReset={resetWhen(view.fit !== "contain", () => void changeView({ fit: "contain" }))}
        >
          {({ labelId }) => (
            <Select
              aria-labelledby={labelId}
              value={view.fit}
              options={FIT_OPTIONS}
              onValueChange={(fit) => void changeView({ fit })}
            />
          )}
        </ProSettingRow>
        {view.fit === "contain" ? (
          <ProSettingRow
            feature="customization"
            label="Background"
            description="Fills the space beside the picture."
            onReset={resetWhen(
              !sameColor(style.background, BLACK),
              () => void changeStyle({ background: BLACK }),
            )}
          >
            {({ labelId }) => (
              <ColorField
                labelId={labelId}
                value={style.background}
                onSend={(background) => changeStyle({ background })}
              />
            )}
          </ProSettingRow>
        ) : null}
        <ProSettingRow
          feature="customization"
          label="Keep proportions"
          description="Resizing the overlay keeps its shape."
          onReset={resetWhen(aspectLocked, () => void update(overlay.id, { aspectLocked: false }))}
        >
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={aspectLocked}
              onCheckedChange={(next) => void update(overlay.id, { aspectLocked: next })}
            />
          )}
        </ProSettingRow>
      </DetailRows>

      <DetailRows title="Magnification">
        <ProSettingRow
          feature="magnification"
          label="Magnify"
          description="Enlarges a part of the picture. It stays live."
          onReset={resetWhen(zoomed, () => void changeView({ zoomPercent: 100, panX: 0, panY: 0 }))}
        >
          {() => (
            <LiveSlider
              label="Magnify"
              min={100}
              max={MAX_ZOOM}
              step={25}
              value={view.zoomPercent}
              unit="%"
              unitName="percent"
              onSend={(zoomPercent) => changeView({ zoomPercent })}
            />
          )}
        </ProSettingRow>
        {zoomed ? (
          <>
            <ProSettingRow feature="magnification" label="Left to right">
              {() => (
                <LiveSlider
                  label="Left to right"
                  min={-PAN_RANGE}
                  max={PAN_RANGE}
                  step={20}
                  value={view.panX}
                  unitName="from the middle"
                  onSend={(panX) => changeView({ panX })}
                />
              )}
            </ProSettingRow>
            <ProSettingRow feature="magnification" label="Top to bottom">
              {() => (
                <LiveSlider
                  label="Top to bottom"
                  min={-PAN_RANGE}
                  max={PAN_RANGE}
                  step={20}
                  value={view.panY}
                  unitName="from the middle"
                  onSend={(panY) => changeView({ panY })}
                />
              )}
            </ProSettingRow>
          </>
        ) : null}
      </DetailRows>
    </>
  );
}
