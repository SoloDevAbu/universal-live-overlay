import { HashRouter } from "react-router";
import { AppProviders } from "@/app/AppProviders";
import { AppRoutes } from "@/app/AppRoutes";

// Hash routing: the app is loaded from local files, where there is no server
// to answer deep paths.
export function App() {
  return (
    <AppProviders>
      <HashRouter>
        <AppRoutes />
      </HashRouter>
    </AppProviders>
  );
}
