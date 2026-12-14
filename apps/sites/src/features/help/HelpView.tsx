import { HelpAccordion, HelpChatBanner, HelpPage, HelpSection, HelpStatus, SitesLocaleContext, type HelpTab } from "@dcl/one-ui";
import { useContext, useState } from "react";

import { useAuth } from "@/data/lib/auth/context";
import type { Service } from "@/data/lib/help/status";

import {
  CREATOR_FUND_CONTACT_EMAIL,
  CREATOR_FUND_CONTACT_TRACKING_NAME,
  CREATOR_FUND_FAQ,
} from "../creator-fund/faq";
import { FULL_FAQ_URL, SUPPORT_EMAIL, helpContent, type HelpContent } from "./content";
import { useIntercom, type IntercomSettings } from "./intercom";
import { useServiceStatus } from "./useServiceStatus";

export type HelpTabId = "faq" | "creator-fund" | "support-updates";

const INTERCOM_SETTINGS: IntercomSettings = { alignment: "right" };

const creatorFundTracking = new Map(CREATOR_FUND_FAQ.map((entry) => [entry.id, entry.trackingName]));

export type HelpViewProps = {
  readonly services: readonly Service[];
  readonly statusPageUrl: string;
  /** Empty: no chat widget. */
  readonly intercomAppId: string;
  /** A Creator Fund control was used: a question opened, or the contact address clicked. */
  readonly onCreatorFundClick?: (button: string) => void;
  readonly initialTab?: HelpTabId;
};

function CreatorFundSection({ copy, onClick }: {
  copy: HelpContent["creatorFund"];
  onClick?: (button: string) => void;
}) {
  return (
    <HelpSection
      title={copy.title}
      description={copy.paragraph}
      footer={
        <>
          {copy.contactPrompt}{" "}
          <a
            href={`mailto:${CREATOR_FUND_CONTACT_EMAIL}`}
            onClick={() => onClick?.(CREATOR_FUND_CONTACT_TRACKING_NAME)}
          >
            {CREATOR_FUND_CONTACT_EMAIL}
          </a>
        </>
      }
    >
      <HelpAccordion
        items={copy.items}
        onOpen={(id) => {
          const name = creatorFundTracking.get(id);
          if (name) onClick?.(name);
        }}
      />
    </HelpSection>
  );
}

export function HelpView({
  services,
  statusPageUrl,
  intercomAppId,
  onCreatorFundClick,
  initialTab = "faq",
}: HelpViewProps) {
  const locale = useContext(SitesLocaleContext)?.locale ?? "en";
  const copy = helpContent[locale];
  const tabs: readonly HelpTab<HelpTabId>[] = [
    { id: "faq", label: copy.tabs.faq, icon: "faq" },
    { id: "creator-fund", label: copy.tabs.creatorFund, icon: "creatorFund" },
    { id: "support-updates", label: copy.tabs.supportUpdates, icon: "supportUpdates" },
  ];
  const [tab, setTab] = useState<HelpTabId>(initialTab);
  const report = useServiceStatus(services);
  // The signed-in account as the page knows it now, so signing in or out here reaches the chat.
  const { address } = useAuth();
  const [showContact, setShowContact] = useState(false);
  const { chatAvailable, openMessenger } = useIntercom(intercomAppId, INTERCOM_SETTINGS, address);
  const openChat = () => setShowContact(!openMessenger());

  return (
    <HelpPage
      title={copy.title}
      description={copy.description}
      tabs={tabs}
      activeTab={tab}
      onTabChange={setTab}
      status={
        <HelpStatus
          label={copy.status.title}
          serviceStateLabels={copy.status.serviceStates}
          report={
            report && {
              overall: report.overall,
              overallText: copy.status[report.overall],
              services: report.services,
            }
          }
          detailsLabel={copy.status.details}
          detailsHref={statusPageUrl}
        />
      }
      banner={
        <HelpChatBanner
          title={copy.chat.title}
          subtitle={
            showContact ? `${copy.chat.contactPrompt} ${SUPPORT_EMAIL}.` : copy.chat.subtitle
          }
          actionLabel={copy.chat.button}
          {...(showContact
            ? {
                emailAction: {
                  address: SUPPORT_EMAIL,
                  label: copy.chat.emailButton,
                  copyLabel: copy.chat.copyEmailButton,
                  copiedLabel: copy.chat.emailCopied,
                  copySuccessAnnouncement: copy.chat.copyEmailSuccess,
                  copyFailureAnnouncement: copy.chat.copyEmailFailure,
                  copyFailureHint: copy.chat.copyEmailRetryHint,
                },
                onAction: chatAvailable ? openChat : undefined,
              }
            : { onAction: openChat })}
        />
      }
    >
      {tab === "faq" ? (
        <HelpSection
          key="faq"
          title={copy.faq.title}
          description={
            <>
              {copy.faq.paragraph} <a href={FULL_FAQ_URL}>{copy.faq.ctaLink}.</a>
            </>
          }
        >
          <HelpAccordion items={copy.faq.items.map((item, index) => ({ id: `faq-${index}`, ...item }))} />
        </HelpSection>
      ) : tab === "creator-fund" ? (
        <CreatorFundSection copy={copy.creatorFund} key="creator-fund" onClick={onCreatorFundClick} />
      ) : (
        <HelpSection key="support-updates" title={copy.supportUpdates.title}>
          <HelpAccordion items={copy.supportUpdates.items.map((item, index) => ({ id: `support-${index}`, ...item }))} />
        </HelpSection>
      )}
    </HelpPage>
  );
}
