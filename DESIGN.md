# Vibe Downloader Design System Context

## Design Register

Product UI. Design serves repeated task management, download diagnosis, and daily desktop utility.

## Visual Direction

The design language is Fluent-inspired + Geek Chic.

Default surfaces should feel familiar, native, and attractive to mainstream users. Advanced engine information should appear through deliberate expansion, not in the default scan path.

Design keywords:

- quiet
- precise
- native
- fast
- trustworthy
- refined

## Theme Strategy

Dark mode is the primary craft target, but the app should follow the system theme by default.

Dark theme scene:

A user keeps the app open beside a browser or code editor while downloading large files in the evening. The app should be low-glare, readable, and calm, with vivid highlights only when activity deserves attention.

Light theme scene:

A user checks downloads during office work in a bright environment. The app should look clean and native, with enough contrast for dense task rows and status indicators.

## Color Strategy

Use a restrained base palette with purposeful high-energy accents.

Rules:

- Neutrals form most of the interface.
- Accent color is used for primary actions, active navigation, progress, focus, and selected states.
- High-energy colors are reserved for active speed moments, completion feedback, and engine visualizations.
- Paused, queued, inactive, and low-priority states use desaturated gray.
- Error and warning colors must remain immediately recognizable and accessible.
- Avoid a one-note purple, blue, beige, brown, or slate-only palette.

Recommended dark tokens:

- `surface.root`: `oklch(0.145 0.006 255)`
- `surface.base`: `oklch(0.18 0.008 255)`
- `surface.frame`: `surface.base` mixed with 3% of `accent.primary` (titlebar, command bar, sidebar, status bar)
- `canvas.edge`: `oklch(0.27 0.011 255)` (1px stroke around the content canvas)
- `surface.raised`: `oklch(0.25 0.011 255)`
- `surface.overlay`: `oklch(0.255 0.013 255 / 0.82)` (floating status window and tray menu only; they sit over the desktop)
- `surface.popover`: `oklch(0.255 0.013 255)` (dialogs, palette, toasts, menus, tooltips: opaque, because nothing blurs behind them and the task list would read through the copy)
- `border.subtle`: `oklch(0.33 0.012 255)`
- `text.primary`: `oklch(0.93 0.006 255)`
- `text.secondary`: `oklch(0.84 0.008 255)`
- `text.muted`: `oklch(0.7 0.008 255)`
- `accent.primary`: `oklch(0.76 0.14 235)`
- `accent.energy`: `oklch(0.78 0.18 170)`
- `accent.peak`: `oklch(0.74 0.18 305)`
- `status.success`: `oklch(0.8 0.14 150)`
- `status.warning`: `oklch(0.88 0.12 75)`
- `status.danger`: `oklch(0.8 0.16 25)`

Recommended light tokens:

- `surface.root`: `oklch(0.975 0.004 255)`
- `surface.base`: `oklch(0.955 0.006 255)`
- `surface.frame`: `surface.base` mixed with 3% of `accent.primary`
- `canvas.edge`: `oklch(0.87 0.009 255)`, plus a soft drop shadow so the light canvas lifts off the frame
- `surface.raised`: `oklch(1 0.002 255)`
- `surface.overlay`: `oklch(1 0.002 255 / 0.94)`
- `surface.popover`: `oklch(1 0.002 255)`
- `border.subtle`: `oklch(0.84 0.01 255)`
- `text.primary`: `oklch(0.22 0.012 255)`
- `text.secondary`: `oklch(0.28 0.015 255)`
- `text.muted`: `oklch(0.43 0.012 255)`
- `accent.primary`: `oklch(0.4 0.18 235)`
- `accent.energy`: `oklch(0.38 0.15 165)`
- `status.success`: `oklch(0.27 0.14 150)`
- `status.warning`: `oklch(0.48 0.13 65)` (reads as amber; the earlier `oklch(0.3 0.14 75)` rendered olive-brown, and `oklch(0.52 0.13 65)` fell to 4.3:1 for a 12px badge on its tint)
- `status.danger`: `oklch(0.38 0.18 25)`

## Typography

Use system-native product typography.

Recommended stack:

```css
font-family: var(--vibe-font-sans);
```

For data-heavy values:

```css
font-family: "Geist Mono", "JetBrains Mono", "Cascadia Mono", ui-monospace, monospace;
font-variant-numeric: tabular-nums;
```

Rules:

- Use fixed rem sizes, not viewport-scaled type.
- Body copy should stay within 65 to 75 characters when prose is shown.
- Dense UI labels may be compact, but must remain readable at 100 percent scaling. The floor is `text-2xs` (11px); never set an arbitrary smaller size. The 64px floating ball is the one exception, at 10px (9px only for a speed value of nine or more characters), because its full status is in its tooltip and accessible label.
- The main window zooms with Ctrl/Cmd `+`/`-`/`0` (`zoomHotkeysEnabled`), so layouts must hold when zoom pushes the window into a narrower breakpoint.
- Download speed, ETA, file size, percentages, and connection counts must not cause layout jitter.

## Layout

Primary structure:

- Custom titlebar and command bar.
- Left navigation.
- Dense task list.
- Optional right detail panel.
- Bottom global status bar.

Frame and canvas: the titlebar, command bar, sidebar, and status bar are one `surface.frame` layer with no dividers between them. The content (task list, centers, settings) sits on an inset `surface.root` canvas with a 12px leading radius and a `canvas.edge` stroke; that stroke is the only line between chrome and content. On narrow windows the canvas runs edge to edge.

Task rows have no rules between them. A 4px gap separates rows; hover and selection draw a rounded plate (selection adds an inset accent outline), and failed or waiting rows keep a hairline outline in their status hue, with the recovery band as the row's lower section.

Responsive behavior:

- Wide window: navigation, task list, and detail panel can be visible together.
- Medium window (560–1199px, including a window snapped to half a screen): detail panel becomes an overlay drawer that stops above the status bar, and a docked panel closes instead of turning into a drawer when the window shrinks; below 1024px, or under 600px tall, the command bar moves into the titlebar so the list keeps the height. Below 1024px the navigation is a 5rem rail with an 11px label under every icon, never icons alone.
- Narrow window (below 560px, the `md` breakpoint): task rows become compact single-column cards with 44px targets and bottom navigation, but the default task model remains list-based. A snapped desktop window with a mouse is not a narrow window.

Do not use a default grid of large task cards for the main task manager. It reduces scan speed and weakens comparison between tasks.

## Components

Core components:

- Task row
- Task row expanded detail
- Chunk heatmap
- Connection list
- Command palette
- Navigation sidebar
- Status bar
- Info bar
- Settings controls
- Toast notification
- Confirmation sheet for destructive actions

Component requirements:

- Every interactive component needs default, hover, focus, active, disabled, loading, and error states.
- Icon buttons need tooltips and accessible labels.
- Primary destructive actions need confirmation or undo.
- Focus rings must be visible in both dark and light themes.
- Color cannot be the only state indicator.

## Motion

Motion should communicate state.

Use motion for:

- Expanding task details.
- Reordering task rows.
- Opening command palette.
- Completion feedback.
- Progress interpolation.
- Error attention when user action is required.

Avoid:

- Page-load choreography.
- Slow decorative spring animations.
- Animated layout changes for every progress tick.
- Motion that delays task actions.

Timing:

- Most UI transitions: 150 to 250 ms.
- Command palette: 120 to 180 ms.
- Detail expansion: 180 to 260 ms.
- Progress visual interpolation can be continuous, but real engine events should be batched.
- Active progress fills glide linearly over `--motion-progress` (800 ms) between ticks; idle fills settle in 150 ms.

Motion vocabulary (each one carries a state change):

- Navigation: the selected item's plate slides between entries (shared layout, 280 ms); a view settles in from 6px below at 40% opacity (220 ms) without remounting the list.
- Live transfer: a sheen travels along a fill only while bytes arrive (downloading with speed above zero), offset per chunk so parallel connections do not pulse together. In the task list it runs only on the row being looked at (hovered, focused, or selected), because the app sits beside other work for hours. The status bar shows an energy dot while anything transfers; it pings three times when transfers start, then holds still. Nothing moves while the window is in the background.
- State flips: a row's status badge re-enters when its state changes, Pause/Resume glyphs cross-rotate, and a checkbox check settles in.
- Completion: a success-tinted fade over the row (opacity only, so reduced motion keeps it).
- Surfaces: popovers, menus, and tooltips grow from their trigger side.

Reduced motion removes the sheen, the ping, the slide, the view settle, and the glyph rotation; fades that report state stay.

## Glass And Mica

Use glass or Mica-style surfaces sparingly.

Allowed:

- Titlebar.
- Sidebar.
- Command palette.
- Floating sheets.
- Context menus.

Avoid:

- Full task list blur.
- Nested glass cards.
- Blur behind dense text.
- Decorative glass panels that do not communicate hierarchy.

## Data Visualization

Engine visualizations should feel precise and useful, not decorative.

Use:

- Chunk heatmaps for range progress.
- Small sparklines for speed history.
- Connection health indicators.
- Disk I/O and network bottleneck labels.
- Server capability badges such as Range supported, resumable, limited, changed.

Default view should summarize diagnosis in plain language. Detail view can expose technical evidence.

## Accessibility

- Keyboard navigation must cover all primary workflows.
- Command palette is an accelerator, not the only path.
- All state changes need accessible text equivalents.
- Minimum touch or click target should be 32 px for desktop dense UI and 40 px where practical; below the `md` breakpoint it is 44 px (the compact density preset keeps 36 px).
- Text contrast should meet WCAG AA.
- Windows Contrast themes (`forced-colors`) remove box-shadows and repaint backgrounds. Any state drawn only as a ring, plate, or fill (focus, selection, pressed, checkbox, switch, progress) needs a system-color rule in the forced-colors block at the end of `globals.css`.
- The chunk heatmap needs a textual summary and tooltip details.

## Design Bans

- No gradient text.
- No large decorative glassmorphism.
- No side-stripe accent borders.
- No generic identical card grids for core task management.
- No full-saturation inactive states.
- No invented controls where standard desktop controls work better.
- No hidden advanced state that makes errors impossible to diagnose.
