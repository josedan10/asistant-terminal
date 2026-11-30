import { Dashboard } from "./Dashboard.tsx";
import { useOverview } from "./useOverview.ts";

export function App() {
  return <Dashboard overview={useOverview()} />;
}
