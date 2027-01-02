//! Grid resize and reflow.

use std::cmp::{Ordering, max, min};
use std::mem;

use crate::index::{Boundary, Column, Line};
use crate::term::cell::{Flags, ResetDiscriminant};

use crate::grid::raw::Slot;
use crate::grid::row::Row;
use crate::grid::{Dimensions, Grid, GridCell};

impl<T: GridCell + Default + PartialEq> Grid<T> {
    /// Resize the grid's width and/or height.
    pub fn resize<D>(&mut self, reflow: bool, lines: usize, columns: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        // Use empty template cell for resetting cells due to resize.
        let template = mem::take(&mut self.cursor.template);

        match self.lines.cmp(&lines) {
            Ordering::Less => self.grow_lines(lines),
            Ordering::Greater => self.shrink_lines(lines),
            Ordering::Equal => (),
        }

        // Komando patch: the hidden history rewraps the same way as the rest.
        if !self.hidden.is_empty() && self.columns != columns {
            self.reflow_hidden(reflow, columns);
        }

        // Komando patch: raw lines are as wide as the grid was until they're rewrapped.
        let old_columns = self.columns;
        self.raw.raw_store().set_columns(old_columns);

        match self.columns.cmp(&columns) {
            Ordering::Less => self.grow_columns(reflow, columns),
            Ordering::Greater => self.shrink_columns(reflow, columns),
            Ordering::Equal => (),
        }

        // Restore template cell.
        self.cursor.template = template;

        // Komando patch: rows of the old width are no use any more.
        self.report_rows_left();
    }

    /// Komando patch: rewrap the hidden history to `columns`, as the history of a grid one blank
    /// line tall. Its newest row doesn't wrap (see `hide_history`), so the blank line stays apart.
    fn reflow_hidden(&mut self, reflow: bool, columns: usize) {
        let rows = mem::take(&mut self.hidden);
        let mut grid = Grid::<T>::new(1, self.columns, usize::MAX / 2);
        // The bytes of the hidden raw lines are in this grid's store.
        self.raw.raw_store().set_columns(self.columns);
        mem::swap(self.raw.raw_store(), grid.raw.raw_store());
        grid.raw.put_history_above(rows.into_iter());
        if columns > self.columns {
            grid.grow_columns(reflow, columns);
        } else {
            grid.shrink_columns(reflow, columns);
        }
        // Its spare rows go with it, and their bytes are in the store it gives back.
        grid.raw.truncate();
        self.hidden = grid.raw.take_history().into();
        mem::swap(self.raw.raw_store(), grid.raw.raw_store());
        self.trim_hidden();
        // Rows that were joined or split are stored in full again.
        self.untrimmed_hidden = self.hidden.len();
    }

    /// Add lines to the visible area.
    ///
    /// Alacritty keeps the cursor at the bottom of the terminal as long as there
    /// is scrollback available. Once scrollback is exhausted, new lines are
    /// simply added to the bottom of the screen.
    fn grow_lines<D>(&mut self, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        let lines_added = target - self.lines;

        // Need to resize before updating buffer.
        self.raw.grow_visible_lines(target);
        self.lines = target;

        let history_size = self.history_size();
        let from_history = min(history_size, lines_added);

        // Move existing lines up for every line that couldn't be pulled from history.
        if from_history != lines_added {
            let delta = lines_added - from_history;
            self.scroll_up(&(Line(0)..Line(target as i32)), delta);
        }

        // Move cursor down for every line pulled from history.
        self.saved_cursor.point.line += from_history;
        self.cursor.point.line += from_history;

        self.display_offset = self.display_offset.saturating_sub(lines_added);
        self.decrease_scroll_limit(lines_added);
    }

    /// Remove lines from the visible area.
    ///
    /// The behavior in Terminal.app and iTerm.app is to keep the cursor at the
    /// bottom of the screen. This is achieved by pushing history "out the top"
    /// of the terminal window.
    ///
    /// Alacritty takes the same approach.
    fn shrink_lines<D>(&mut self, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        // Scroll up to keep content inside the window.
        let required_scrolling = (self.cursor.point.line.0 as usize + 1).saturating_sub(target);
        if required_scrolling > 0 {
            self.scroll_up(&(Line(0)..Line(self.lines as i32)), required_scrolling);

            // Clamp cursors to the new viewport size.
            self.cursor.point.line = min(self.cursor.point.line, Line(target as i32 - 1));
        }

        // Clamp saved cursor, since only primary cursor is scrolled into viewport.
        self.saved_cursor.point.line = min(self.saved_cursor.point.line, Line(target as i32 - 1));

        self.raw.rotate((self.lines - target) as isize);
        self.raw.shrink_visible_lines(target);
        self.lines = target;
    }

    /// Komando patch: rewrap the raw lines of the history that wrapped at the old width, for
    /// `grow_columns` and `shrink_columns` to leave alone: they'd have to make their cells, on a
    /// Scrollback of long lines ten times the work and memory. `rows` are all rows, the bottom one
    /// first. The view stays on the lines it is on, as they'd have it.
    fn rewrap_raw_lines(&mut self, rows: Vec<Slot<T>>, columns: usize) -> Vec<Slot<T>> {
        let old = self.raw.raw_store().columns();
        let raw_wraps = |slot: &Slot<T>| slot.raw().is_some_and(|line| line.wraps && line.cols as usize == old);
        if !rows.iter().any(raw_wraps) {
            return rows;
        }
        let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
        let display_offset = self.display_offset;
        let mut new = Vec::with_capacity(rows.len());
        let (mut line, mut scratch) = (Vec::new(), Vec::new());
        let mut rows = rows.into_iter().enumerate().peekable();
        while let Some((i, slot)) = rows.next() {
            let ends_line = i > cursor_buffer_line && slot.raw().is_some_and(|_| !raw_wraps(&slot));
            if !ends_line || !rows.peek().is_some_and(|(_, above)| raw_wraps(above)) {
                new.push(slot);
                continue;
            }
            line.push(slot);
            while let Some((_, slot)) = rows.next_if(|(_, slot)| raw_wraps(slot)) {
                line.push(slot);
            }
            // The line may have started in a row that isn't raw.
            let whole = rows.peek().and_then(|(_, above)| above.stored()).is_none_or(|above| {
                !above[Column(above.len() - 1)].flags().contains(Flags::WRAPLINE)
            });
            // Of the line's rows, this many are below the top row of the view, which stays put.
            let count = line.len();
            let below = display_offset.saturating_sub(i).min(count);
            if whole && self.raw.raw_store().rewrap(&mut line, columns, &mut scratch) && below > 0 {
                let above = (count - below) * old;
                let above = if columns < old { above / columns } else { above.div_ceil(columns) };
                self.display_offset = (self.display_offset + line.len() - above).saturating_sub(below);
            }
            new.append(&mut line);
        }
        new
    }

    /// Grow number of columns in each row, reflowing if necessary.
    fn grow_columns(&mut self, reflow: bool, columns: usize) {
        // Check if a row needs to be wrapped.
        let should_reflow = |row: &Row<T>| -> bool {
            let len = Column(row.len());
            reflow && len.0 > 0 && len < columns && row[len - 1].flags().contains(Flags::WRAPLINE)
        };

        self.columns = columns;

        let mut reversed: Vec<Slot<T>> = Vec::with_capacity(self.raw.len());
        let mut cursor_line_delta = 0;

        // Remove the linewrap special case, by moving the cursor outside of the grid.
        if self.cursor.input_needs_wrap && reflow {
            self.cursor.input_needs_wrap = false;
            self.cursor.point.column += 1;
        }

        let mut rows = self.raw.take_all();
        if reflow {
            rows = self.rewrap_raw_lines(rows, columns);
        }

        for (i, slot) in rows.drain(..).enumerate().rev() {
            // Check if reflowing should be performed.
            let last_row = match reversed.last_mut() {
                // Komando patch: a raw line says whether it wraps without its cells, and one that
                // was rewrapped already is as wide as it gets.
                Some(last) if last.raw().is_some_and(|line| !line.wraps || line.cols as usize == columns) => None,
                Some(last) if should_reflow(self.raw.raw_store().row(last)) => Some(last),
                _ => None,
            };
            let Some(last_row) = last_row else {
                reversed.push(slot);
                continue;
            };
            let last_row = self.raw.raw_store().row_mut(last_row);
            let mut row = self.raw.raw_store().into_row(slot);

            // Remove wrap flag before appending additional cells.
            if let Some(cell) = last_row.last_mut() {
                cell.flags_mut().remove(Flags::WRAPLINE);
            }

            // Remove leading spacers when reflowing wide char to the previous line.
            let mut last_len = last_row.len();
            if last_len >= 1
                && last_row[Column(last_len - 1)].flags().contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                last_row.shrink(last_len - 1);
                last_len -= 1;
            }

            // Don't try to pull more cells from the next line than available.
            let mut num_wrapped = columns - last_len;
            let len = min(row.len(), num_wrapped);

            // Insert leading spacer when there's not enough room for reflowing wide char.
            let mut cells = if row[Column(len - 1)].flags().contains(Flags::WIDE_CHAR) {
                num_wrapped -= 1;

                let mut cells = row.front_split_off(len - 1);

                let mut spacer = T::default();
                spacer.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);
                cells.push(spacer);

                cells
            } else {
                row.front_split_off(len)
            };

            // Add removed cells to previous row and reflow content.
            last_row.append(&mut cells);

            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;

            if i == cursor_buffer_line && reflow {
                // Resize cursor's line and reflow the cursor if necessary.
                let mut target = self.cursor.point.sub(self, Boundary::Cursor, num_wrapped);

                // Clamp to the last column, if no content was reflown with the cursor.
                if target.column.0 == 0 && row.is_clear() {
                    self.cursor.input_needs_wrap = true;
                    target = target.sub(self, Boundary::Cursor, 1);
                }
                self.cursor.point.column = target.column;

                // Get required cursor line changes. Since `num_wrapped` is smaller than `columns`
                // this will always be either `0` or `1`.
                let line_delta = self.cursor.point.line - target.line;

                if line_delta != 0 && row.is_clear() {
                    continue;
                }

                cursor_line_delta += line_delta.0 as usize;
            } else if row.is_clear() {
                if i < self.display_offset {
                    // Since we removed a line, rotate down the viewport.
                    self.display_offset = self.display_offset.saturating_sub(1);
                }

                // Rotate cursor down if content below them was pulled from history.
                if i < cursor_buffer_line {
                    self.cursor.point.line += 1;
                }

                // Don't push line into the new buffer.
                continue;
            }

            if let Some(cell) = last_row.last_mut() {
                // Set wrap flag if next line still has cells.
                cell.flags_mut().insert(Flags::WRAPLINE);
            }

            reversed.push(row.into());
        }

        // Komando patch: every row is as wide as the grid from here on.
        for slot in &mut reversed {
            slot.drop_decoded();
        }
        self.raw.raw_store().set_columns(columns);

        // Make sure we have at least the viewport filled.
        if reversed.len() < self.lines {
            let delta = (self.lines - reversed.len()) as i32;
            self.cursor.point.line = max(self.cursor.point.line - delta, Line(0));
            reversed.resize_with(self.lines, || Row::new(columns).into());
        }

        // Pull content down to put cursor in correct position, or move cursor up if there's no
        // more lines to delete below the cursor.
        if cursor_line_delta != 0 {
            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
            let available = min(cursor_buffer_line, reversed.len() - self.lines);
            let overflow = cursor_line_delta.saturating_sub(available);
            for mut slot in reversed.drain(reversed.len() + overflow - cursor_line_delta..) {
                self.raw.raw_store().release(&mut slot);
            }
            self.cursor.point.line = max(self.cursor.point.line - overflow, Line(0));
        }

        // Reverse iterator and fill all rows that are still too short.
        let mut new_raw = Vec::with_capacity(reversed.len());
        for mut slot in reversed.drain(..).rev() {
            if !slot.is_raw() {
                let row = self.raw.raw_store().row_mut(&mut slot);
                if row.len() < columns {
                    row.grow(columns);
                }
            }
            new_raw.push(slot);
        }

        self.raw.replace_inner(new_raw);

        // Clamp display offset in case lines above it got merged.
        self.display_offset = min(self.display_offset, self.history_size());
    }

    /// Shrink number of columns in each row, reflowing if necessary.
    fn shrink_columns(&mut self, reflow: bool, columns: usize) {
        self.columns = columns;

        // Remove the linewrap special case, by moving the cursor outside of the grid.
        if self.cursor.input_needs_wrap && reflow {
            self.cursor.input_needs_wrap = false;
            self.cursor.point.column += 1;
        }

        let mut new_raw: Vec<Slot<T>> = Vec::with_capacity(self.raw.len());
        let mut buffered: Option<Vec<T>> = None;

        let mut rows = self.raw.take_all();
        if reflow {
            rows = self.rewrap_raw_lines(rows, columns);
        }
        for (i, slot) in rows.drain(..).enumerate().rev() {
            // Komando patch: a raw line that fits stays as it is, and so does one that was
            // rewrapped already. The cursor's own may have to wrap blank cells before the cursor.
            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
            if buffered.is_none()
                && i != cursor_buffer_line
                && slot.raw().is_some_and(|line| line.cols as usize <= columns)
            {
                new_raw.push(slot);
                continue;
            }
            let mut row = self.raw.raw_store().into_row(slot);

            // Append lines left over from the previous row.
            if let Some(buffered) = buffered.take() {
                // Add a column for every cell added before the cursor, if it goes beyond the new
                // width it is then later reflown.
                let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                if i == cursor_buffer_line {
                    self.cursor.point.column += buffered.len();
                }

                row.append_front(buffered);
            }

            loop {
                // Remove all cells which require reflowing.
                let mut wrapped = match row.shrink(columns) {
                    Some(wrapped) if reflow => wrapped,
                    _ => {
                        let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                        if reflow && i == cursor_buffer_line && self.cursor.point.column > columns {
                            // If there are empty cells before the cursor, we assume it is explicit
                            // whitespace and need to wrap it like normal content.
                            Vec::new()
                        } else {
                            // Since it fits, just push the existing line without any reflow.
                            new_raw.push(row.into());
                            break;
                        }
                    },
                };

                // Insert spacer if a wide char would be wrapped into the last column.
                if row.len() >= columns
                    && row[Column(columns - 1)].flags().contains(Flags::WIDE_CHAR)
                {
                    let mut spacer = T::default();
                    spacer.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);

                    let wide_char = mem::replace(&mut row[Column(columns - 1)], spacer);
                    wrapped.insert(0, wide_char);
                }

                // Remove wide char spacer before shrinking.
                let len = wrapped.len();
                if len > 0 && wrapped[len - 1].flags().contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                    if len == 1 {
                        row[Column(columns - 1)].flags_mut().insert(Flags::WRAPLINE);
                        new_raw.push(row.into());
                        break;
                    } else {
                        // Remove the leading spacer from the end of the wrapped row.
                        wrapped[len - 2].flags_mut().insert(Flags::WRAPLINE);
                        wrapped.truncate(len - 1);
                    }
                }

                // Set line as wrapped if cells got removed.
                if let Some(cell) = row.last_mut() {
                    cell.flags_mut().insert(Flags::WRAPLINE);
                }
                new_raw.push(row.into());

                if wrapped
                    .last()
                    .map(|c| c.flags().contains(Flags::WRAPLINE) && i >= 1)
                    .unwrap_or(false)
                    && wrapped.len() < columns
                {
                    // Make sure previous wrap flag doesn't linger around.
                    if let Some(cell) = wrapped.last_mut() {
                        cell.flags_mut().remove(Flags::WRAPLINE);
                    }

                    // Add removed cells to start of next row.
                    buffered = Some(wrapped);
                    break;
                } else {
                    // Reflow cursor if a line below it is deleted.
                    let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                    if (i == cursor_buffer_line && self.cursor.point.column < columns)
                        || i < cursor_buffer_line
                    {
                        self.cursor.point.line = max(self.cursor.point.line - 1, Line(0));
                    }

                    // Reflow the cursor if it is on this line beyond the width.
                    if i == cursor_buffer_line && self.cursor.point.column >= columns {
                        // Since only a single new line is created, we subtract only `columns`
                        // from the cursor instead of reflowing it completely.
                        self.cursor.point.column -= columns;
                    }

                    // Make sure new row is at least as long as new width.
                    let occ = wrapped.len();
                    if occ < columns {
                        wrapped.resize_with(columns, T::default);
                    }
                    row = Row::from_vec(wrapped, occ);

                    if i < self.display_offset {
                        // Since we added a new line, rotate up the viewport.
                        self.display_offset += 1;
                    }
                }
            }
        }

        // Reverse iterator and use it as the new grid storage.
        let mut reversed: Vec<Slot<T>> = new_raw.drain(..).rev().collect();
        let max_rows = min(self.max_scroll_limit + self.lines, reversed.len());
        for mut slot in reversed.drain(max_rows..) {
            self.raw.raw_store().release(&mut slot);
        }
        // Komando patch: every row is as wide as the grid from here on.
        for slot in &mut reversed {
            slot.drop_decoded();
        }
        self.raw.raw_store().set_columns(columns);
        self.raw.replace_inner(reversed);

        // Clamp display offset in case some lines went off.
        self.display_offset = min(self.display_offset, self.history_size());

        // Reflow the primary cursor, or clamp it if reflow is disabled.
        if !reflow {
            self.cursor.point.column = min(self.cursor.point.column, Column(columns - 1));
        } else if self.cursor.point.column == columns
            && !self[self.cursor.point.line][Column(columns - 1)].flags().contains(Flags::WRAPLINE)
        {
            self.cursor.input_needs_wrap = true;
            self.cursor.point.column -= 1;
        } else {
            self.cursor.point = self.cursor.point.grid_clamp(self, Boundary::Cursor);
        }

        // Clamp the saved cursor to the grid.
        self.saved_cursor.point.column = min(self.saved_cursor.point.column, Column(columns - 1));
    }
}
