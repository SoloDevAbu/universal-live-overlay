import { TriangleAlert } from "lucide-react";
import { Component, type ReactNode } from "react";
import { Button, EmptyState } from "@/components/ui";

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  failed: boolean;
}

/**
 * Keeps a crash in one screen from blanking the whole window. The sidebar
 * stays usable, and the screen can be retried. Give it a `key` that changes
 * on navigation so moving to another screen clears the error.
 *
 * The error is not shown or logged here: its text could contain window
 * titles. React already reports it to the developer console.
 */
export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  override state: ErrorBoundaryState = { failed: false };

  static getDerivedStateFromError(): ErrorBoundaryState {
    return { failed: true };
  }

  override render() {
    if (!this.state.failed) return this.props.children;
    return (
      <EmptyState
        tone="error"
        icon={<TriangleAlert />}
        title="This screen ran into a problem"
        description="Your overlays are not affected. Try again, or open another screen."
        action={
          <Button variant="primary" onClick={() => this.setState({ failed: false })}>
            Try again
          </Button>
        }
      />
    );
  }
}
