import type { IconifyIcon } from "@iconify/react/offline";
import type { ReactNode } from "react";
import { NavLink } from "react-router-dom";
import antigravityIconUrl from "../shared/assets/icons/antigravity.svg";
import cursorIconUrl from "../shared/assets/icons/cursor.svg";
import devinIconUrl from "../shared/assets/icons/devin.svg";
import { Icon } from "../shared/ui/Icon";
import { TooltipTrigger } from "../shared/ui/TooltipTrigger";
import { activityIcon, claudeIcon, homeIcon, logoutIcon, openAiIcon, providerIcon, searchIcon, settingsIcon } from "../shared/ui/icons";
import { adminAuthStore, useAdminAuth } from "../shared/auth/adminAuth";
import { useAppStore } from "../shared/store/appStore";
import { useUpdateStore } from "../shared/store/updateStore";
import styles from "./IconRail.module.scss";

type RailItem = {
  path: string;
  label: string;
  icon: IconifyIcon | string;
  badge?: "cursor" | "codex" | "claude-code" | "antigravity" | "devin" | "update";
};

export function IconRail({ onOpenPalette }: { onOpenPalette: () => void }) {
  const { cursorHarness, codexHarness, claudeCodeHarness, antigravityHarness, devinHarness } = useAppStore();
  const { availableVersion } = useUpdateStore();
  const auth = useAdminAuth();
  const cursorLocal = cursorHarness?.settings_applied ?? false;
  const codexConnected = codexHarness?.integration === "enabled";
  const claudeCodeConnected = claudeCodeHarness?.integration === "enabled";
  const antigravityConnected = antigravityHarness?.integration === "enabled";
  const devinConnected = devinHarness?.integration === "enabled";
  const items: RailItem[] = [
    { path: "/", label: t("Overview"), icon: homeIcon },
    { path: "/calls", label: t("Calls"), icon: activityIcon },
    { path: "/providers", label: t("Providers"), icon: providerIcon },
    {
      path: "/cursor",
      label: cursorHarness ? `Cursor · ${cursorLocal ? t("Local: on") : t("Local: off")}` : "Cursor",
      icon: cursorIconUrl,
      badge: "cursor",
    },
    {
      path: "/codex",
      label: codexHarness ? `Codex · ${codexConnected ? t("Connected") : t("Not connected")}` : "Codex",
      icon: openAiIcon,
      badge: "codex",
    },
    {
      path: "/claude-code",
      label: claudeCodeHarness ? `Claude Code · ${claudeCodeConnected ? t("Connected") : t("Not connected")}` : "Claude Code",
      icon: claudeIcon,
      badge: "claude-code",
    },
    {
      path: "/antigravity",
      label: antigravityHarness ? `Antigravity · ${antigravityConnected ? t("Connected") : t("Not connected")}` : "Antigravity",
      icon: antigravityIconUrl,
      badge: "antigravity",
    },
    {
      path: "/devin",
      label: devinHarness ? `Devin · ${devinConnected ? t("Connected") : t("Not connected")}` : "Devin",
      icon: devinIconUrl,
      badge: "devin",
    },
  ];
  const settingsLabel = availableVersion ? `${t("Settings")} · ${t("Update available")}` : t("Settings");

  return <nav className={styles.rail} aria-label={t("Main menu")}>
    <TooltipTrigger label={`${t("Command palette")} (Ctrl+K)`} placement="right">
      <button type="button" className={styles.item} aria-label={t("Command palette")} onClick={onOpenPalette}>
        <Icon icon={searchIcon} size="1.25em" />
      </button>
    </TooltipTrigger>
    <div className={styles.items}>
      {items.map((item) => <RailLink key={item.path} item={item}>
        {item.badge === "cursor" && cursorHarness && <span
          className={styles.badge}
          data-on={cursorLocal || undefined}
          title={t("Local proxy configuration only; Remote SSH is not verified.")}
        />}
        {item.badge === "codex" && codexHarness && <span className={styles.badge} data-on={codexConnected || undefined} aria-hidden="true" />}
        {item.badge === "claude-code" && claudeCodeHarness && <span className={styles.badge} data-on={claudeCodeConnected || undefined} aria-hidden="true" />}
        {item.badge === "antigravity" && antigravityHarness && <span className={styles.badge} data-on={antigravityConnected || undefined} aria-hidden="true" />}
        {item.badge === "devin" && devinHarness && <span className={styles.badge} data-on={devinConnected || undefined} aria-hidden="true" />}
      </RailLink>)}
    </div>
    <div className={styles.bottom}>
      {auth.required && auth.authenticated && (
        <TooltipTrigger label={t("Sign out")} placement="right">
          <button
            type="button"
            className={styles.item}
            aria-label={t("Sign out")}
            onClick={() => void adminAuthStore.logout()}
          >
            <Icon icon={logoutIcon} size="1.25em" />
          </button>
        </TooltipTrigger>
      )}
      <RailLink item={{ path: "/settings", label: settingsLabel, icon: settingsIcon, badge: "update" }}>
        {availableVersion && <span className={styles.badge} data-alert aria-hidden="true" />}
      </RailLink>
    </div>
  </nav>;
}

function RailLink({ item, children }: { item: RailItem; children?: ReactNode }) {
  return <TooltipTrigger label={item.label} placement="right">
    <NavLink to={item.path} end={item.path === "/"} className={styles.item}>
      {typeof item.icon === "string" ? <Icon src={item.icon} size="1.25em" /> : <Icon icon={item.icon} size="1.25em" />}
      {children}
    </NavLink>
  </TooltipTrigger>;
}
