/**
 * Scripted motion shared with the CSS tokens of `styles/signal.css` (`--duration-*`,
 * `--ease-settle`), which the Web Animations API cannot read. Android mirrors these values in
 * RowArrivals.kt.
 */
export const DURATION = {
  instant: 90,
  quick: 160,
  base: 260,
  slow: 420,
  epic: 700,
} as const

export const EASE_SETTLE = 'cubic-bezier(0.16, 1, 0.3, 1)'

/**
 * A row joining the end of the conversation rises a few pixels from slightly smaller and comes
 * into focus. It ends exactly at rest, so nothing remains applied once it has arrived.
 */
export const ARRIVAL: { keyframes: Keyframe[], options: KeyframeAnimationOptions } = {
  keyframes: [
    {
      opacity: 0,
      transform: 'translateY(10px) scale(0.985)',
      filter: 'blur(3px)',
      transformOrigin: '50% 100%',
    },
    {
      opacity: 1,
      transform: 'none',
      filter: 'none',
      transformOrigin: '50% 100%',
    },
  ],
  options: { duration: DURATION.slow, easing: EASE_SETTLE },
}
