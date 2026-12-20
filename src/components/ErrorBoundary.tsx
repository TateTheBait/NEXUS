import { Component, type ErrorInfo, type ReactNode } from "react";

interface Props {
  /** Short name of the area, shown in the fallback ("the file list", "the app"). */
  area: string;
  children: ReactNode;
}
interface State {
  error: Error | null;
}

/**
 * Contains a rendering failure to one area instead of blanking the window, and
 * shows the real error so it can be reported. Nothing here is user data.
 */
export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`[NEXUS] ${this.props.area} crashed`, error, info.componentStack);
  }

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div role="alert" className="flex h-full flex-col items-start gap-2 overflow-auto p-4 text-[12.5px]">
        <p className="font-semibold text-danger">Something went wrong in {this.props.area}.</p>
        <p className="text-fg-2">This is a bug in NEXUS, not a problem with your files. No file operation was interrupted by it.</p>
        <pre className="max-w-full whitespace-pre-wrap rounded-[3px] bg-bg-0 p-2 font-mono text-[11px] text-fg-3">{error.message}</pre>
        <button type="button" className="rounded-[3px] border border-line px-2 py-1 text-fg-1 hover:bg-bg-3" onClick={() => this.setState({ error: null })}>
          Try again
        </button>
      </div>
    );
  }
}
