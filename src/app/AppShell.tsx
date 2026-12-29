import { useEffect, useRef } from "react";
import { NavLink, Outlet, useLocation, useNavigate } from "react-router";
import { Button } from "@/components/ui";
import { LeftClosedNotice } from "@/features/layouts/LeftClosedNotice";
import { LicenseBadge } from "@/features/license/LicenseBadge";
import { UpdateBanner } from "@/features/updates/UpdateBanner";
import { onIpcEvent } from "@/ipc/events";
import { cn } from "@/lib/cn";
import { isMac } from "@/lib/platform";
import { useAppInfoStore } from "@/stores/appInfo";
import { ErrorBoundary } from "./ErrorBoundary";
import { APP_NAME, APP_ROUTES, isScreen, LICENSE_ROUTE, SCREENS } from "./routes";
import { StorageNotice } from "./StorageNotice";

/** The route a Ctrl / Cmd + digit press asks for, if any. */
function routeForKey(event: KeyboardEvent) {
  const modifier = isMac() ? event.metaKey : event.ctrlKey;
  if (!modifier || event.altKey || event.shiftKey) return undefined;
  const match = /^Digit([1-9])$/.exec(event.code);
  return match ? APP_ROUTES[Number(match[1]) - 1] : undefined;
}

function navLinkClasses({ isActive }: { isActive: boolean }) {
  return cn(
    "flex h-8 items-center gap-2.5 rounded-md px-2 text-sm transition-colors",
    isActive
      ? "bg-accent-soft font-medium text-accent"
      : "text-muted hover:bg-surface-hover hover:text-text",
  );
}

/** The frame around every screen: sidebar navigation and the content area. */
export function AppShell() {
  const location = useLocation();
  const navigate = useNavigate();
  const mainRef = useRef<HTMLElement>(null);
  const firstRender = useRef(true);
  const appInfo = useAppInfoStore((store) => store.state);
  const modifierName = isMac() ? "Meta" : "Control";

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      // Not while a dialog is open: it would be thrown away, and the shortcut
      // recorder needs these keys for itself.
      if (event.defaultPrevented || document.querySelector('[role="dialog"], [role="alertdialog"]'))
        return;
      const route = routeForKey(event);
      if (!route) return;
      event.preventDefault();
      navigate(route.path);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [navigate]);

  // The tray menu and the "new capture" shortcut ask for a screen by path.
  useEffect(
    () =>
      onIpcEvent("app:navigate", (path) => {
        if (isScreen(path)) navigate(path);
      }),
    [navigate],
  );

  // After navigation, name the window after the screen and move focus to its
  // heading, so keyboard and screen-reader users land in the new content.
  useEffect(() => {
    const route = SCREENS.find((candidate) => candidate.path === location.pathname);
    document.title = route ? `${route.label} · ${APP_NAME}` : APP_NAME;
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    mainRef.current?.querySelector("h1")?.focus();
  }, [location.pathname]);

  return (
    <div className="flex h-full">
      {/* A button and not a link: the address after the # is the screen. */}
      <Button
        className="-translate-y-20 absolute top-3 left-3 z-30 focus:translate-y-0"
        onClick={() => mainRef.current?.querySelector("h1")?.focus()}
      >
        Skip to content
      </Button>
      <div className="flex w-56 shrink-0 flex-col border-border border-r bg-surface-sunken p-3">
        <nav aria-label="Main">
          <div className="mb-4 px-2 pt-1 font-semibold tracking-tight">{APP_NAME}</div>
          <ul className="flex flex-col gap-0.5">
            {APP_ROUTES.map((route, index) => (
              <li key={route.path}>
                <NavLink
                  to={route.path}
                  end={route.path === "/"}
                  aria-keyshortcuts={`${modifierName}+${index + 1}`}
                  className={navLinkClasses}
                >
                  <route.icon className="size-4 shrink-0" aria-hidden="true" />
                  {route.label}
                </NavLink>
              </li>
            ))}
          </ul>
        </nav>
        <footer className="mt-auto flex flex-col gap-2 pt-3">
          <NavLink to={LICENSE_ROUTE.path} className={navLinkClasses}>
            <LICENSE_ROUTE.icon className="size-4 shrink-0" aria-hidden="true" />
            {LICENSE_ROUTE.label} <LicenseBadge />
          </NavLink>
          {appInfo.status === "ready" ? (
            <p className="px-2 text-muted text-xs">Version {appInfo.info.version}</p>
          ) : null}
        </footer>
      </div>
      <main ref={mainRef} className="min-w-0 flex-1 overflow-y-auto">
        <StorageNotice />
        <UpdateBanner />
        <LeftClosedNotice />
        <div className="mx-auto max-w-4xl px-8 py-7">
          <ErrorBoundary key={location.pathname}>
            <Outlet />
          </ErrorBoundary>
        </div>
      </main>
    </div>
  );
}
