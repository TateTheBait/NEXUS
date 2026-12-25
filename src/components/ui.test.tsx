import { cleanup, fireEvent, render } from "@testing-library/react";
import { useState } from "react";
import { afterEach, expect, it } from "vitest";
import { Choices } from "./ui";

afterEach(cleanup);

function Fruit({ first }: { first: string | null }) {
  const [on, setOn] = useState(first);
  return (
    <Choices role="radiogroup" aria-label="Fruit">
      {["apple", "pear", "plum"].map((f) => (
        <button key={f} type="button" role="radio" aria-checked={on === f} disabled={f === "pear"} onClick={() => setOn(f)}>
          {f}
        </button>
      ))}
    </Choices>
  );
}

it("choices: one Tab stop, and the arrow keys choose", () => {
  const r = render(<Fruit first={null} />);
  const get = (name: string) => r.getByRole("radio", { name });
  const stops = () => r.getAllByRole("radio").filter((b) => !(b as HTMLButtonElement).disabled && b.tabIndex === 0);
  expect(stops()).toEqual([get("apple")]);
  get("apple").focus();
  // Past the one that is not available, and around.
  fireEvent.keyDown(get("apple"), { key: "ArrowRight" });
  expect(document.activeElement).toBe(get("plum"));
  expect(get("plum").getAttribute("aria-checked")).toBe("true");
  expect(stops()).toEqual([get("plum")]);
  fireEvent.keyDown(get("plum"), { key: "ArrowDown" });
  expect(get("apple").getAttribute("aria-checked")).toBe("true");
  // Shortcuts such as Alt+Left are not for the group.
  fireEvent.keyDown(get("apple"), { key: "ArrowRight", altKey: true });
  expect(document.activeElement).toBe(get("apple"));
});
