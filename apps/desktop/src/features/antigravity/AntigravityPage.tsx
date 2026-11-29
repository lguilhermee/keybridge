import { useMemo } from "react";
import { useI18n } from "../../i18n/store";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { Card } from "../../shared/ui/Card";
import { ModelSelect } from "../../shared/ui/ModelSelect";
import { Switch } from "../../shared/ui/Switch";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import { selectableModelOptions } from "../../shared/utils/selectableModelOptions";
import { PageContent } from "../../shell/layout/PageContent";
import { PageActions } from "../../shell/PageActions";
import styles from "./AntigravityPage.module.scss";

/** Connects the local Antigravity desktop app and CLI to Keybridge models. */
export function AntigravityPage() {
  const { antigravityHarness, antigravityBusy, models, providers } = useAppStore();
  const { locale } = useI18n();
  const integration = antigravityHarness?.integration ?? "disabled";
  const on = integration !== "disabled";
  const switchLabel = on ? t("Disconnect Antigravity") : t("Connect Antigravity");
  const stateLabel = integration === "enabled"
    ? t("Connected")
    : integration === "degraded" ? t("Waiting") : t("Not connected");
  const configured = antigravityHarness?.configured_models ?? 0;
  const offered = antigravityHarness?.offered_models ?? 0;
  const usedSlots = antigravityHarness?.used_slots ?? 0;
  const maxModels = antigravityHarness?.max_models ?? 32;
  const selectedModels = antigravityHarness?.selected_models ?? [];
  const modelOptions = useMemo(
    () => selectableModelOptions(models, providers, locale),
    [locale, models, providers],
  );
  const offeredSummary = configured > offered
    ? t("{offered} of {configured} models ({used} / {max} slots)", {
      offered,
      configured,
      used: usedSlots,
      max: maxModels,
    })
    : t("{offered} models ({used} / {max} slots)", {
      offered,
      used: usedSlots,
      max: maxModels,
    });

  const content = <div className={styles.page}>
    <Card as="section" aria-label={t("Antigravity connection")}>
      <div className={styles.row}>
        <strong>{t("Status")}</strong>
        <span className={styles.value} data-state={integration}>{stateLabel}</span>
      </div>
      {integration === "degraded" && <div className={styles.row}>
        <span className={styles.hint}>{configured
          ? t("Antigravity is using its own settings until the External API is enabled again under Settings, Network.")
          : t("Antigravity is using its own settings until a model is added on the Providers page.")}</span>
      </div>}
      <div className={styles.row}>
        <div className={styles.labelBlock}>
          <strong>{t("Models to expose")}</strong>
          <span className={styles.hint}>
            {selectedModels.length > 0
              ? t("Selected models include all supported thinking levels, including Max.")
              : t("Automatic mode balances models across providers within Antigravity's 32-slot limit.")}
          </span>
        </div>
        <ModelSelect
          mode="multiple"
          label={t("Models")}
          options={modelOptions}
          value={selectedModels}
          disabled={antigravityBusy || !antigravityHarness || modelOptions.length === 0}
          onChange={(next) => void appStore.setAntigravityModels(next)}
        />
      </div>
      <div className={styles.row}>
        <strong>{t("Models offered to Antigravity")}</strong>
        <span className={styles.value}>{offeredSummary}</span>
      </div>
      {antigravityHarness?.model && <div className={styles.row}>
        <strong>{t("Default model in Antigravity")}</strong>
        <code className={styles.value}>{antigravityHarness.model}</code>
      </div>}
      <div className={styles.row}>
        <strong>{t("Antigravity configuration file")}</strong>
        <code className={styles.value}>{antigravityHarness?.config_path ?? ""}</code>
      </div>
      {antigravityHarness && !antigravityHarness.installed && <div className={styles.row}>
        <span className={styles.hint}>{t("No Antigravity config folder was found on this computer. It is created when you connect.")}</span>
      </div>}
    </Card>
    <ul className={styles.notes}>
      <li>{t("Restart Antigravity after connecting, disconnecting, or changing exposed models so its language server reloads the gateway catalog.")}</li>
      <li>{t("Antigravity reaches Keybridge through its native gateway and the local External API, which is turned on automatically.")}</li>
      <li>{t("Thinking-capable models are grouped automatically into Antigravity's native thinking effort selector (Low, Medium, High, XHigh, Max).")}</li>
      <li>{t("Antigravity reserves 32 custom gateway slots across all models and thinking levels. Your plugins, skills, and previous gateway settings are preserved and restored when you disconnect or Keybridge stops.")}</li>
    </ul>
  </div>;

  return <>
    <PageActions position="left">
      <div className={styles.actions}>
        <span className={styles.status}>{stateLabel}</span>
        <TooltipTrigger label={switchLabel}>
          <Switch
            checked={on}
            disabled={antigravityBusy || !antigravityHarness}
            label={switchLabel}
            onChange={(enabled) => void appStore.setAntigravityEnabled(enabled)}
          />
        </TooltipTrigger>
      </div>
    </PageActions>
    <PageContent title="Antigravity" sections={[{ key: "antigravity", estimatedHeight: 520, content }]} />
  </>;
}
