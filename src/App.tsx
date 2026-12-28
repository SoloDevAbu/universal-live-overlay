import { HashRouter } from "react-router";
import { AppProviders } from "@/app/AppProviders";
import { AppRoutes } from "@/app/AppRoutes";
import { WindowErrorBoundary } from "@/app/ErrorBoundary";

// Hash routing: the app is loaded from local files, where there is no server
// to answer deep paths.
export function App() {
  return (
    <WindowErrorBoundary>
      <AppProviders>
        <HashRouter>
          <AppRoutes />
        </HashRouter>
      </AppProviders>
    </WindowErrorBoundary>
  );
}
