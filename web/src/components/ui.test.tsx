import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { ConfirmDialog, StatusBadge } from "./ui";
import { nextPath } from "../pages/Access";
import { every } from "../pages/Schedules";

// jsdom has no <dialog> methods.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

describe("ConfirmDialog", () => {
  it("acts only after the exact name is typed, and starts empty each time", () => {
    const onConfirm = vi.fn();
    const props = { title: "Delete", confirmText: "orders", actionLabel: "Delete it", onConfirm, onClose: () => {} };
    const { rerender } = render(<ConfirmDialog open {...props}>Gone forever</ConfirmDialog>);
    const button = screen.getByRole("button", { name: "Delete it" });
    const input = screen.getByLabelText("Type orders to confirm");
    expect(button).toBeDisabled();
    fireEvent.change(input, { target: { value: "order" } });
    expect(button).toBeDisabled();
    fireEvent.change(input, { target: { value: "orders" } });
    fireEvent.click(button);
    expect(onConfirm).toHaveBeenCalledTimes(1);

    rerender(<ConfirmDialog open={false} {...props}>Gone forever</ConfirmDialog>);
    rerender(<ConfirmDialog open {...props}>Gone forever</ConfirmDialog>);
    expect(screen.getByLabelText("Type orders to confirm")).toHaveValue("");
  });
});

describe("StatusBadge", () => {
  it("never shows an unfinished verification as passed", () => {
    render(<StatusBadge status="not_established" />);
    expect(screen.getByText("Not established")).toBeInTheDocument();
    expect(screen.queryByText(/passed/i)).toBeNull();
  });
});

describe("nextPath", () => {
  it.each([
    ["/migrations/3", "/migrations/3"],
    ["//evil.example", "/"],
    ["/\\evil.example", "/"],
    ["https://evil.example", "/"],
    ["/a\nb", "/"],
    [null, "/"],
  ])("%s → %s", (input, out) => expect(nextPath(input)).toBe(out));
});

describe("every", () => {
  it.each([
    [5, "every 5 minutes"],
    [60, "every hour"],
    [180, "every 3 hours"],
    [1440, "every day"],
    [10080, "every 7 days"],
  ])("%i", (m, s) => expect(every(m)).toBe(s));
});
