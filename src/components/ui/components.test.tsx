import { screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { showToast } from "@/stores/toasts";
import { renderUi } from "@/test/render";
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  EmptyState,
  IconButton,
  List,
  ListItem,
  PageHeader,
  Section,
  SegmentedControl,
  Select,
  SettingRow,
  ShortcutKeys,
  Slider,
  Switch,
  TextField,
  Tooltip,
} from ".";

function SwitchExample({ disabled = false }: { disabled?: boolean }) {
  const [checked, setChecked] = useState(false);
  return (
    <>
      <span id="label">Click-through</span>
      <span id="help">Clicks pass to the window underneath.</span>
      <Switch
        aria-labelledby="label"
        aria-describedby="help"
        checked={checked}
        onCheckedChange={setChecked}
        disabled={disabled}
      />
    </>
  );
}

function SliderExample({ onCommit }: { onCommit?: (value: number) => void }) {
  const [value, setValue] = useState(50);
  return (
    <Slider
      label="Opacity"
      min={10}
      max={100}
      step={5}
      value={value}
      valueText={`${value} percent`}
      onValueChange={setValue}
      onValueCommit={onCommit}
    />
  );
}

const SELECT_OPTIONS = [
  { value: "fps15", label: "15 FPS" },
  { value: "fps30", label: "30 FPS" },
  { value: "fps60", label: "60 FPS", disabled: true },
] as const;

function SelectExample() {
  const [value, setValue] = useState<(typeof SELECT_OPTIONS)[number]["value"]>("fps30");
  return (
    <Select
      aria-label="Refresh rate"
      value={value}
      options={SELECT_OPTIONS}
      onValueChange={setValue}
    />
  );
}

const SEGMENT_OPTIONS = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
] as const;

function SegmentedExample() {
  const [value, setValue] = useState<(typeof SEGMENT_OPTIONS)[number]["value"]>("system");
  return (
    <SegmentedControl
      label="Theme"
      value={value}
      options={SEGMENT_OPTIONS}
      onValueChange={setValue}
    />
  );
}

function DialogExample() {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>
        Open
      </button>
      <Dialog
        open={open}
        onOpenChange={setOpen}
        title="Rename layout"
        description="Pick a short name."
        footer={<Button onClick={() => setOpen(false)}>Done</Button>}
      >
        <TextField label="Name" defaultValue="Coding" />
      </Dialog>
    </>
  );
}

function ConfirmExample({ onConfirm }: { onConfirm: () => void }) {
  const [open, setOpen] = useState(true);
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={setOpen}
      title="Delete layout?"
      description="This cannot be undone."
      confirmLabel="Delete"
      onConfirm={onConfirm}
    />
  );
}

describe("Button", () => {
  it("is a button that works with mouse, Enter and Space", async () => {
    const onClick = vi.fn();
    const { user } = renderUi(<Button onClick={onClick}>Save</Button>);
    const button = screen.getByRole("button", { name: "Save" });
    expect(button).toHaveAttribute("type", "button");

    await user.click(button);
    await user.keyboard("{Enter}");
    await user.keyboard(" ");

    expect(onClick).toHaveBeenCalledTimes(3);
  });

  it("cannot be used while disabled", async () => {
    const onClick = vi.fn();
    const { user } = renderUi(
      <Button disabled onClick={onClick}>
        Save
      </Button>,
    );

    await user.click(screen.getByRole("button", { name: "Save" }));
    await user.tab();

    expect(onClick).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Save" })).not.toHaveFocus();
  });

  it("can give its look to a link", () => {
    renderUi(
      <Button asChild variant="primary">
        <a href="#somewhere">Go</a>
      </Button>,
    );
    expect(screen.getByRole("link", { name: "Go" })).toHaveClass("bg-accent");
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});

describe("IconButton", () => {
  it("is named by its label and shows it as a tooltip on focus", async () => {
    const onClick = vi.fn();
    const { user } = renderUi(
      <IconButton label="Delete layout" onClick={onClick}>
        <svg aria-hidden="true" />
      </IconButton>,
    );

    await user.tab();
    const button = screen.getByRole("button", { name: "Delete layout" });
    expect(button).toHaveFocus();
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Delete layout");

    await user.keyboard("{Enter}");
    expect(onClick).toHaveBeenCalledOnce();
  });
});

describe("Tooltip", () => {
  it("describes its control while focused and hides on Escape", async () => {
    const { user } = renderUi(
      <Tooltip content="Keeps the overlay above other windows">
        <button type="button">Pin</button>
      </Tooltip>,
    );
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();

    await user.tab();
    const tooltip = await screen.findByRole("tooltip");
    expect(tooltip).toHaveTextContent("Keeps the overlay above other windows");
    expect(screen.getByRole("button", { name: "Pin" })).toHaveAccessibleDescription(
      "Keeps the overlay above other windows",
    );

    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("tooltip")).not.toBeInTheDocument());
  });
});

describe("Switch", () => {
  it("is a named, described switch toggled by click and by Space", async () => {
    const { user } = renderUi(<SwitchExample />);
    const control = screen.getByRole("switch", { name: "Click-through" });
    expect(control).toHaveAccessibleDescription("Clicks pass to the window underneath.");
    expect(control).not.toBeChecked();

    await user.click(control);
    expect(control).toBeChecked();

    await user.keyboard(" ");
    expect(control).not.toBeChecked();
  });

  it("does not change while disabled", async () => {
    const { user } = renderUi(<SwitchExample disabled />);
    const control = screen.getByRole("switch", { name: "Click-through" });
    await user.click(control);
    expect(control).toBeDisabled();
    expect(control).not.toBeChecked();
  });
});

describe("Slider", () => {
  it("exposes its name, range and value", () => {
    renderUi(<SliderExample />);
    const slider = screen.getByRole("slider", { name: "Opacity" });
    expect(slider).toHaveAttribute("aria-valuemin", "10");
    expect(slider).toHaveAttribute("aria-valuemax", "100");
    expect(slider).toHaveAttribute("aria-valuenow", "50");
    expect(slider).toHaveAttribute("aria-valuetext", "50 percent");
  });

  it("moves with the arrow, Home and End keys and stays in range", async () => {
    const onCommit = vi.fn();
    const { user } = renderUi(<SliderExample onCommit={onCommit} />);
    const slider = screen.getByRole("slider", { name: "Opacity" });

    await user.tab();
    expect(slider).toHaveFocus();
    await user.keyboard("{ArrowRight}");
    expect(slider).toHaveAttribute("aria-valuenow", "55");
    expect(onCommit).toHaveBeenLastCalledWith(55);

    await user.keyboard("{ArrowLeft}{ArrowLeft}");
    expect(slider).toHaveAttribute("aria-valuenow", "45");

    await user.keyboard("{End}{ArrowRight}");
    expect(slider).toHaveAttribute("aria-valuenow", "100");

    await user.keyboard("{Home}{ArrowLeft}");
    expect(slider).toHaveAttribute("aria-valuenow", "10");
    expect(slider).toHaveAttribute("aria-valuetext", "10 percent");
  });
});

describe("Select", () => {
  it("is a named combobox showing the current choice", () => {
    renderUi(<SelectExample />);
    const trigger = screen.getByRole("combobox", { name: "Refresh rate" });
    expect(trigger).toHaveTextContent("30 FPS");
    expect(trigger).toHaveAttribute("aria-expanded", "false");
  });

  it("opens, lists its options and chooses one with the keyboard", async () => {
    const { user } = renderUi(<SelectExample />);
    const trigger = screen.getByRole("combobox", { name: "Refresh rate" });

    await user.tab();
    expect(trigger).toHaveFocus();
    await user.keyboard("{Enter}");

    const listbox = await screen.findByRole("listbox");
    const items = within(listbox).getAllByRole("option");
    expect(items.map((item) => item.textContent)).toEqual(["15 FPS", "30 FPS", "60 FPS"]);
    expect(within(listbox).getByRole("option", { name: "30 FPS" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(within(listbox).getByRole("option", { name: "60 FPS" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );

    await user.keyboard("{ArrowUp}{Enter}");

    await waitFor(() => expect(screen.queryByRole("listbox")).not.toBeInTheDocument());
    expect(screen.getByRole("combobox", { name: "Refresh rate" })).toHaveTextContent("15 FPS");
  });

  it("closes on Escape without changing the choice", async () => {
    const { user } = renderUi(<SelectExample />);
    await user.click(screen.getByRole("combobox", { name: "Refresh rate" }));
    await screen.findByRole("listbox");

    await user.keyboard("{ArrowUp}{Escape}");

    await waitFor(() => expect(screen.queryByRole("listbox")).not.toBeInTheDocument());
    expect(screen.getByRole("combobox", { name: "Refresh rate" })).toHaveTextContent("30 FPS");
  });
});

describe("SegmentedControl", () => {
  it("is a named radio group with one option checked", () => {
    renderUi(<SegmentedExample />);
    const group = screen.getByRole("radiogroup", { name: "Theme" });
    expect(within(group).getAllByRole("radio")).toHaveLength(3);
    expect(within(group).getByRole("radio", { name: "System" })).toBeChecked();
  });

  it("is one tab stop, and arrow keys move the choice", async () => {
    const { user } = renderUi(
      <>
        <SegmentedExample />
        <button type="button">After</button>
      </>,
    );

    await user.tab();
    expect(screen.getByRole("radio", { name: "System" })).toHaveFocus();
    await user.keyboard("{ArrowRight}");
    expect(screen.getByRole("radio", { name: "Light" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Light" })).toHaveFocus();
    await user.keyboard("{ArrowLeft}{ArrowLeft}");
    expect(screen.getByRole("radio", { name: "Dark" })).toBeChecked();

    await user.tab();
    expect(screen.getByRole("button", { name: "After" })).toHaveFocus();
  });

  it("chooses with a click", async () => {
    const { user } = renderUi(<SegmentedExample />);
    await user.click(screen.getByRole("radio", { name: "Dark" }));
    expect(screen.getByRole("radio", { name: "Dark" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "System" })).not.toBeChecked();
  });
});

describe("Dialog", () => {
  it("is a modal dialog named by its title and described by its description", async () => {
    const { user } = renderUi(<DialogExample />);
    await user.click(screen.getByRole("button", { name: "Open" }));

    const dialog = screen.getByRole("dialog", { name: "Rename layout" });
    expect(dialog).toHaveAccessibleDescription("Pick a short name.");
    // Everything behind a modal dialog is hidden from assistive technology.
    expect(screen.queryByRole("button", { name: "Open" })).not.toBeInTheDocument();
  });

  it("puts focus on its first field, keeps it inside, and returns it on Escape", async () => {
    const { user } = renderUi(<DialogExample />);
    const opener = screen.getByRole("button", { name: "Open" });
    await user.click(opener);

    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByRole("textbox", { name: "Name" })).toHaveFocus();

    await user.tab();
    expect(within(dialog).getByRole("button", { name: "Done" })).toHaveFocus();
    await user.tab();
    expect(within(dialog).getByRole("button", { name: "Close" })).toHaveFocus();
    await user.tab();
    expect(within(dialog).getByRole("textbox", { name: "Name" })).toHaveFocus();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() => expect(opener).toHaveFocus());
  });

  it("closes with its close button", async () => {
    const { user } = renderUi(<DialogExample />);
    await user.click(screen.getByRole("button", { name: "Open" }));
    await user.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("ConfirmDialog", () => {
  it("starts on Cancel so Enter does not destroy anything", async () => {
    const onConfirm = vi.fn();
    const { user } = renderUi(<ConfirmExample onConfirm={onConfirm} />);
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();

    await user.keyboard("{Enter}");

    expect(onConfirm).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("confirms and closes", async () => {
    const onConfirm = vi.fn();
    const { user } = renderUi(<ConfirmExample onConfirm={onConfirm} />);
    await user.click(screen.getByRole("button", { name: "Delete" }));
    expect(onConfirm).toHaveBeenCalledOnce();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

/** The hidden element through which a toast is read out, once it holds `text`. */
async function findAnnouncement(text: string) {
  return waitFor(() => {
    const announcer = screen
      .getAllByRole("status")
      .find(
        (element) =>
          element.getAttribute("aria-live") !== "off" && element.textContent?.includes(text),
      );
    if (!announcer) throw new Error(`"${text}" has not been announced`);
    return announcer;
  });
}

describe("Toaster", () => {
  it("shows a message, announces it politely and lets it be dismissed", async () => {
    const { user } = renderUi(<div />);
    showToast({ tone: "success", title: "Layout saved", description: "Coding" });

    const toast = (await screen.findByText("Layout saved")).closest("li") as HTMLElement;
    expect(toast).toHaveTextContent("Coding");
    const announcement = await findAnnouncement("Layout saved");
    expect(announcement).toHaveAttribute("aria-live", "polite");
    expect(announcement).toHaveTextContent("Coding");

    await user.click(within(toast).getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(screen.queryByText("Layout saved")).not.toBeInTheDocument());
  });

  it("announces errors immediately", async () => {
    renderUi(<div />);
    showToast({ tone: "error", title: "Could not save" });
    expect(await findAnnouncement("Could not save")).toHaveAttribute("aria-live", "assertive");
  });

  it("has a labelled region reachable from the keyboard", () => {
    renderUi(<div />);
    expect(screen.getByRole("region", { name: /Notification/ })).toBeInTheDocument();
  });
});

describe("List", () => {
  it("is a named list whose rows expose their title, description and actions", () => {
    renderUi(
      <List label="Saved layouts">
        <ListItem title="Coding" description="2 overlays" actions={<Button>Restore</Button>} />
        <ListItem title="Trading" />
      </List>,
    );
    const list = screen.getByRole("list", { name: "Saved layouts" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("Coding");
    expect(rows[0]).toHaveTextContent("2 overlays");
    expect(within(rows[0] as HTMLElement).getByRole("button", { name: "Restore" })).toBeEnabled();
  });
});

describe("TextField", () => {
  it("is named by its label and accepts typing", async () => {
    const { user } = renderUi(<TextField label="Name" />);
    const field = screen.getByRole("textbox", { name: "Name" });
    await user.type(field, "Coding");
    expect(field).toHaveValue("Coding");
    expect(field).not.toBeInvalid();
  });

  it("announces its error and is marked invalid", () => {
    renderUi(<TextField label="Name" error="Enter a name." />);
    const field = screen.getByRole("textbox", { name: "Name" });
    expect(field).toBeInvalid();
    expect(field).toHaveAccessibleDescription("Enter a name.");
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name.");
  });
});

describe("EmptyState", () => {
  it("shows what is missing and a way forward", () => {
    renderUi(
      <EmptyState
        title="No overlays yet"
        description="Start a capture."
        action={<Button>New capture</Button>}
      />,
    );
    expect(screen.getByText("No overlays yet")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New capture" })).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("is announced when it reports an error", () => {
    renderUi(<EmptyState tone="error" title="Something broke" />);
    expect(screen.getByRole("alert")).toHaveTextContent("Something broke");
  });
});

describe("ShortcutKeys", () => {
  it("draws key caps and reads as words", () => {
    const { container } = renderUi(<ShortcutKeys shortcut="Ctrl+Shift+H" />);
    expect(Array.from(container.querySelectorAll("kbd")).map((key) => key.textContent)).toEqual([
      "Ctrl",
      "Shift",
      "H",
    ]);
    expect(screen.getByText("Control plus Shift plus H")).toBeInTheDocument();
    expect(container.querySelector("[aria-hidden='true'] kbd")).not.toBeNull();
  });
});

describe("page structure", () => {
  it("gives a screen one focusable main heading and named sections", () => {
    renderUi(
      <>
        <PageHeader title="Settings" description="Preferences" actions={<Button>Reset</Button>} />
        <Section title="Privacy">
          <ul>
            <SettingRow label="Hide overlays" description="From screen sharing.">
              {({ labelId, descriptionId }) => (
                <Switch
                  aria-labelledby={labelId}
                  aria-describedby={descriptionId}
                  checked={false}
                  onCheckedChange={() => {}}
                />
              )}
            </SettingRow>
          </ul>
        </Section>
        <Badge tone="success">Live</Badge>
      </>,
    );
    const heading = screen.getByRole("heading", { level: 1, name: "Settings" });
    expect(heading).toHaveAttribute("tabindex", "-1");

    const region = screen.getByRole("region", { name: "Privacy" });
    const control = within(region).getByRole("switch", { name: "Hide overlays" });
    expect(control).toHaveAccessibleDescription("From screen sharing.");
    expect(screen.getByText("Live")).toBeInTheDocument();
  });
});
