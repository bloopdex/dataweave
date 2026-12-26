import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Route, Routes } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import "./index.css";
import { ApiError } from "./lib/api";
import { AuthProvider } from "./lib/auth";
import { Shell } from "./components/Shell";
import { Login, Setup } from "./pages/Access";
import { Account } from "./pages/Account";
import { Overview } from "./pages/Overview";
import { Connections, ConnectionDetail } from "./pages/Connections";
import { Migrations, MigrationDetail, NewMigration } from "./pages/Migrations";
import { Studio } from "./pages/Studio";
import { JobDetail } from "./pages/Job";
import { History, Verification } from "./pages/History";
import { Schedules } from "./pages/Schedules";
import { Monitoring } from "./pages/Monitoring";
import { Ecosystem, EngineDetail } from "./pages/Ecosystem";
import { Advisor } from "./pages/Advisor";
import { Audit, Settings, Users } from "./pages/Admin";
import { NotFound } from "./pages/NotFound";

const qc = new QueryClient({
  defaultOptions: {
    queries: {
      // Client errors (4xx) are answers, not glitches: do not retry them.
      retry: (n, e) => !(e instanceof ApiError && e.status >= 400 && e.status < 500) && n < 2,
      staleTime: 5_000,
    },
  },
});

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={qc}>
      <BrowserRouter>
        <AuthProvider>
          <Routes>
            <Route path="/login" element={<Login />} />
            <Route path="/setup" element={<Setup />} />
            <Route element={<Shell />}>
              <Route index element={<Overview />} />
              <Route path="connections" element={<Connections />} />
              <Route path="connections/:id" element={<ConnectionDetail />} />
              <Route path="migrations" element={<Migrations />} />
              <Route path="migrations/new" element={<NewMigration />} />
              <Route path="migrations/:id" element={<MigrationDetail />} />
              <Route path="migrations/:id/studio" element={<Studio />} />
              <Route path="jobs/:id" element={<JobDetail />} />
              <Route path="verification" element={<Verification />} />
              <Route path="history" element={<History />} />
              <Route path="schedules" element={<Schedules />} />
              <Route path="monitoring" element={<Monitoring />} />
              <Route path="ecosystem" element={<Ecosystem />} />
              <Route path="ecosystem/:engine" element={<EngineDetail />} />
              <Route path="advisor" element={<Advisor />} />
              <Route path="users" element={<Users />} />
              <Route path="audit" element={<Audit />} />
              <Route path="settings" element={<Settings />} />
              <Route path="account" element={<Account />} />
              <Route path="*" element={<NotFound />} />
            </Route>
          </Routes>
        </AuthProvider>
      </BrowserRouter>
    </QueryClientProvider>
  </StrictMode>,
);
