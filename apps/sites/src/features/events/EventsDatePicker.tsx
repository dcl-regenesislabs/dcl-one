import { DateRangeDropdown, formatDateRange, useEventsCopy } from "@dcl/one-ui";

import { addDays } from "./date-range";
import { MAX_DAY_OFFSET } from "./view";

export function EventsDatePicker({
  today,
  value,
  onSelect,
}: {
  today: string;
  value: string;
  onSelect: (date: string) => void;
}) {
  const { locale, text } = useEventsCopy();
  return (
    <DateRangeDropdown
      selection="day"
      // The trigger is an icon on phones: its name carries the chosen day.
      triggerLabel={`${text("Starting day")}, ${formatDateRange({ start: value, end: value }, locale)}`}
      today={today}
      todayLabel={text("Today")}
      value={value}
      min={today}
      max={addDays(today, MAX_DAY_OFFSET)}
      locale={locale}
      labels={{
        previousMonth: text("Previous month"),
        nextMonth: text("Next month"),
        keyboardHint: text(
          "Arrow keys move between days, Home and End to the start and end of the week, Page Up and Page Down between months.",
        ),
      }}
      onSelect={onSelect}
    />
  );
}
