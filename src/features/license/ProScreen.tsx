import { Lock } from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { LICENSE_ROUTE } from "@/app/routes";
import { Button, EmptyState, PageHeader } from "@/components/ui";
import type { Feature } from "@/ipc/bindings/Feature";
import { useIncludes } from "@/stores/license";

export interface ProScreenProps {
  feature: Feature;
  /** The screen's own title, so it is the same screen with and without Pro. */
  title: string;
  /** What the feature does. */
  description: string;
  children: ReactNode;
}

/** A whole screen that belongs to one feature: the screen itself, or what it would offer. */
export function ProScreen({ feature, title, description, children }: ProScreenProps) {
  if (useIncludes(feature)) return children;
  return (
    <>
      <PageHeader title={title} />
      <EmptyState
        icon={<Lock />}
        title={`${title} are part of Pro`}
        description={description}
        action={
          <Button asChild variant="primary">
            <Link to={LICENSE_ROUTE.path}>Unlock Pro</Link>
          </Button>
        }
      />
    </>
  );
}
