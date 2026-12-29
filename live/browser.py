"""Fresh Chromium instance, also embedded for optional execution-node browsers."""

import asyncio
import contextlib
import os

from playwright.async_api import Error as BrowserError
from playwright.async_api import async_playwright


VIEWPORTS = {"desktop": (1280, 800), "phone": (390, 844), "tablet": (768, 1024)}

# Run in an isolated Chromium world so page scripts cannot replace DOM methods
# or include arbitrary strings in the result. Inspect the active document only.
ELEMENTS = """(() => {
    const boxes = new Map()
    const nodes = document.getElementsByTagName('*')
    for (let i = 0; i < Math.min(nodes.length, 4000) && boxes.size < 160; i++) {
        const node = nodes[i]
        const rect = node.getBoundingClientRect()
        const x = Math.max(0, Math.floor(rect.left))
        const y = Math.max(0, Math.floor(rect.top))
        const width = Math.min(innerWidth, Math.ceil(rect.right)) - x
        const height = Math.min(innerHeight, Math.ceil(rect.bottom)) - y
        if (width < 4 || height < 4 || (width === innerWidth && height === innerHeight))
            continue
        if (!node.checkVisibility({opacityProperty: true, visibilityProperty: true}) ||
            !node.contains(document.elementFromPoint(x + width / 2, y + height / 2)))
            continue
        boxes.set([x, y, width, height].join(','), {
            x: x / innerWidth, y: y / innerHeight,
            width: width / innerWidth, height: height / innerHeight
        })
    }
    return Array.from(boxes.values())
})()"""


class Browser:
    def __init__(self, *, allow_local=False):
        self.allow_local = allow_local
        self.started_display = False

    async def __aenter__(self):
        self.engine = await async_playwright().start()
        try:
            self.browser = await self.engine.chromium.launch(
                chromium_sandbox=True, env={"HOME": os.environ["HOME"], "PATH": os.environ["PATH"]}
            )
            width, height = VIEWPORTS["desktop"]
            self.context = await self.browser.new_context(
                accept_downloads=False, viewport={"width": width, "height": height}
            )
            self.context.set_default_timeout(5000)
            await self.context.new_page()
            return self
        except BaseException:
            await self.engine.stop()
            raise

    async def __aexit__(self, *_):
        try:
            await self.browser.close()
        finally:
            await self.engine.stop()

    @property
    def page(self):
        # Playwright keeps creation order and removes closed tabs. A login
        # popup becomes the active display until it closes.
        pages = self.context.pages
        if not pages:
            raise BrowserError("Browser closed")
        return pages[-1]

    async def capture(self):
        async with asyncio.timeout(6):
            while True:
                page = self.page
                try:
                    frame = await page.screenshot(type="jpeg", quality=73, timeout=5000)
                except BrowserError as error:
                    if page.is_closed() and self.context.pages:
                        continue
                    # The first blank tab can precede Chromium's compositor
                    # surface. Await startup only until the capture deadline.
                    # Once ready, a display failure remains terminal for control.
                    if not self.started_display and "Unable to capture screenshot" in str(error):
                        await asyncio.sleep(0.05)
                        continue
                    raise
                if page is self.page:
                    self.started_display = True
                    return frame

    async def capture_with_elements(self):
        # Bound CDP work while the caller owns the control lock. A detached
        # target or slow renderer still permits an ordinary image-only capture.
        try:
            async with asyncio.timeout(5):
                return await self._capture_geometry()
        except (BrowserError, TimeoutError):
            return await self.capture(), []

    async def _capture_geometry(self):
        page = self.page
        client = await self.context.new_cdp_session(page)
        try:
            tree = await client.send("Page.getFrameTree")
            world = await client.send("Page.createIsolatedWorld", {
                "frameId": tree["frameTree"]["frame"]["id"],
                "worldName": "cairn-live-bounds",
            })

            async def bounds():
                result = await client.send("Runtime.evaluate", {
                    "expression": ELEMENTS,
                    "contextId": world["executionContextId"],
                    "returnByValue": True,
                })
                return result["result"].get("value", [])

            # A navigation, popup or scrolling page must never bind a new
            # target to a previous image. Keep the image alone on uncertainty.
            before = await bounds()
            frame = await self.capture()
            if self.page is page and before == await bounds():
                return frame, before
            return frame, []
        finally:
            with contextlib.suppress(BrowserError, TimeoutError):
                async with asyncio.timeout(1):
                    await client.detach()

    async def dispatch(self, event):
        page = self.page
        action = event["action"]
        if action == "navigate":
            from urllib.parse import urlsplit

            url = event["url"]
            target = urlsplit(url)
            local = (
                self.allow_local
                and target.scheme == "http"
                and target.hostname in ("localhost", "127.0.0.1", "::1")
            )
            if not target.hostname or not (local or target.scheme == "https"):
                raise ValueError("HTTPS required")
            await page.goto(url, wait_until="commit")
        elif action == "viewport":
            width, height = VIEWPORTS[event["size"]]
            await page.set_viewport_size({"width": width, "height": height})
        elif action == "tap":
            await page.mouse.click(event["x"], event["y"])
        elif action == "swipe":
            await page.mouse.move(event["x"], event["y"])
            await page.mouse.wheel(event["x"] - event["endX"], event["y"] - event["endY"])
        elif action == "text":
            await page.keyboard.insert_text(event["text"])
        elif action == "key":
            key = event["key"]
            if key == "Back":
                response = await page.go_back(wait_until="commit")
                if response is None and len(self.context.pages) > 1 and not page.is_closed():
                    await page.close()
            elif key in (
                "Enter",
                "Tab",
                "Backspace",
                "Escape",
                "ArrowUp",
                "ArrowDown",
                "ArrowRight",
                "ArrowLeft",
            ):
                await page.keyboard.press(key)
            else:
                raise ValueError("Unsupported browser key")
