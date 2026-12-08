import { appStore, useAppStore } from "../../shared/store/appStore";
import { Card } from "../../shared/ui/Card";
import { Switch } from "../../shared/ui/Switch";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import { PageContent } from "../../shell/layout/PageContent";
import { PageActions } from "../../shell/PageActions";
import styles from "./DevinPage.module.scss";

/** Connects the local Devin desktop app and CLI harness to Keybridge models. */
export function DevinPage() {
  const { devinHarness, devinBusy } = useAppStore();
  const integration = devinHarness?.integration ?? "disabled";
  const on = integration !== "disabled";
  const switchLabel = on ? t("Disconnect Devin") : t("Connect Devin");
  const stateLabel = integration === "enabled"
    ? t("Connected")
    : integration === "degraded" ? t("Waiting") : t("Not connected");

  const content = <div className={styles.page}>
    <Card as="section" aria-label={t("Devin connection")}>
      <div className={styles.row}>
        <strong>{t("Status")}</strong>
        <span className={styles.value} data-state={integration}>{stateLabel}</span>
      </div>
      {integration === "degraded" && <div className={styles.row}>
        <span className={styles.hint}>{devinHarness?.configured_models
          ? t("Devin is using its own settings until Keybridge finishes starting.")
          : t("Devin is using its own settings until a model is added on the Providers page.")}</span>
      </div>}
      <div className={styles.row}>
        <strong>{t("Models available through Keybridge")}</strong>
        <span className={styles.value}>{devinHarness?.configured_models ?? 0}</span>
      </div>
      {devinHarness?.endpoint_url && <div className={styles.row}>
        <strong>{t("Local Connect-RPC endpoint")}</strong>
        <code className={styles.value}>{devinHarness.endpoint_url}</code>
      </div>}
      <div className={styles.row}>
        <strong>{t("Devin Desktop settings file")}</strong>
        <code className={styles.value}>{devinHarness?.config_path ?? ""}</code>
      </div>
      <div className={styles.row}>
        <strong>{t("Devin CLI credentials file")}</strong>
        <code className={styles.value}>{devinHarness?.credentials_path ?? ""}</code>
      </div>
      {devinHarness && !devinHarness.installed && <div className={styles.row}>
        <span className={styles.hint}>{t("No Devin config folder was found on this computer. It is created when you connect.")}</span>
      </div>}
    </Card>
    <ul className={styles.notes}>
      <li>{t("Devin Desktop reloads bundled ACP agents automatically when its settings file changes; start a new session or reload the window to refresh the model picker.")}</li>
      <li>{t("Devin runs its full local harness (tools, MCP servers, compaction, subagents, summarizer, and codemaps) while routing model inference through Keybridge over local Connect-RPC.")}</li>
      <li>{t("Thinking-capable models are grouped into Devin's native Reasoning Effort selector.")}</li>
      <li>{t("Your previous Devin Desktop agent environment and CLI credentials are preserved and restored when you disconnect or Keybridge stops.")}</li>
    </ul>
  </div>;

  return <>
    <PageActions position="left">
      <div className={styles.actions}>
        <span className={styles.status}>{stateLabel}</span>
        <TooltipTrigger label={switchLabel}>
          <Switch
            checked={on}
            disabled={devinBusy || !devinHarness}
            label={switchLabel}
            onChange={(enabled) => void appStore.setDevinEnabled(enabled)}
          />
        </TooltipTrigger>
      </div>
    </PageActions>
    <PageContent title="Devin" sections={[{ key: "devin", estimatedHeight: 460, content }]} />
  </>;
}
