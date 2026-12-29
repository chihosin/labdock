export type Peer = "A" | "B";
export type Session = { writer: Peer | null; requester: Peer | null };
export type Action = "request" | "cancel" | "accept" | "deny" | "release" | "send" | "expire";
export const initial: Session = { writer: "A", requester: null };
export const initialUptime = 12840;
export const requestMs = 30_000;

// A release clears any pending request. Only acceptance transfers ownership.
export function transition(session: Session, peer: Peer, action: Action): Session | undefined {
  const { writer, requester } = session;
  if (action === "request" && peer !== writer && !requester) {
    return writer ? { writer, requester: peer } : { writer: peer, requester: null };
  }
  if ((action === "cancel" || action === "expire") && peer === requester) {
    return { writer, requester: null };
  }
  if (peer !== writer) return;
  if (action === "send") return session;
  if (action === "release") return { writer: null, requester: null };
  if (requester && action === "accept") return { writer: requester, requester: null };
  if (requester && action === "deny") return { writer, requester: null };
}

export function boardStatus(ms: number) {
  return "LabDock | ESP32-S3 | USB Serial/JTAG | uptime " + ms + " ms";
}
