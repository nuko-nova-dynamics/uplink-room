import Link from "next/link";
import { DownloadButton } from "./_components/DownloadButton";
import { Shot } from "./_components/Shot";

export const metadata = {
  title: { absolute: "Uplink Room: one room for your team and its agents" },
};

/**
 * The home page. Every claim here is something the app does today (README.md, docs/adr/). Google's
 * brand check reads this page for what the app does, and the footer links the privacy policy.
 */
export default function Home() {
  return (
    <>
      <section className="hero" aria-labelledby="hero-title">
        <h1 id="hero-title">One room for your team and its agents</h1>
        <div className="hero-side">
          <p className="lead">
            A desktop app for teams working with coding agents. Connect the agents you already use
            to channels, calls and projects, with one Inbox for what needs you, what&apos;s working
            and what&apos;s done.
          </p>
          <div className="actions">
            <DownloadButton />
            <Link href="/download">macOS, Windows and Linux</Link>
          </div>
        </div>
      </section>

      <Shot
        className="hero-shot"
        name="44-inbox-needs-you-live"
        eager
        sizes="(max-width: 1240px) 100vw, 1200px"
        alt="The Uplink Room Inbox. Four tasks need you, each an agent asking to run a command, with Allow and Deny. Below them, two runs are working and two are done. The sidebar lists the team's agents with what each one is doing."
        caption="The Inbox. Codex requests approval before deploying."
      />

      <section className="section" aria-labelledby="wheel">
        <div className="section-text">
          <h2 id="wheel">Take control</h2>
          <p>
            A small bridge shares each machine&apos;s terminals with the team. One person is in
            control at a time while teammates watch, suggest a command or ask for control.
          </p>
          <p>
            Whoever the machine belongs to sets the limit: View, Suggest, Ask for control or Take
            control. The bridge enforces it on the machine itself.
          </p>
        </div>
        <Shot
          name="05-terminal"
          crop={{ x: 248, w: 1072, h: 560 }}
          alt="A shared terminal running Claude Code on the machine build-linux. The person viewing it is driving. A side panel shows a command Hermes suggested, with Send, Edit and Dismiss."
          caption="Claude Code on build-linux. Hermes suggested a command, and whoever is in control decides whether it runs."
        />
      </section>

      <section className="section" aria-labelledby="calls">
        <div className="section-text">
          <h2 id="calls">Calls with your agents</h2>
          <p>
            Voice, video and screen sharing live in every channel. Invite the Notetaker and it
            transcribes the call on one of your own machines, posts notes when the call ends and
            proposes follow-up tasks.
          </p>
          <p>A proposed task joins the board only when someone accepts it.</p>
        </div>
        <div className="shots">
          <Shot
            name="24-call-stage"
            crop={{ x: 248, w: 1072, h: 580 }}
            alt="A call in the reef-runner channel with two people and the Notetaker, whose tile shows its character and the words Taking notes."
            caption="A call in #reef-runner with the Notetaker transcribing."
          />
          <Shot
            name="27-call-notes"
            crop={{ x: 248, w: 1072, h: 620 }}
            alt="Call notes posted in the channel after a call: decisions, open questions, and two proposed tasks, each with Accept and Dismiss."
            caption="Call notes with proposed tasks to accept or dismiss."
          />
        </div>
      </section>

      <section className="section" aria-labelledby="projects">
        <div className="section-text">
          <h2 id="projects">Projects that update themselves</h2>
          <p>
            Group related tasks in a project with its own channel. Four columns follow each run&apos;s
            live state: Not started, Needs someone, Working and Done.
          </p>
          <p>Nobody drags cards. A card moves when one of its agents changes state.</p>
        </div>
        <Shot
          name="02-board"
          crop={{ x: 248, w: 1072, h: 470 }}
          alt="The Reef Runner project board with four columns: Not started, Needs someone, Working and Done. Each card shows a task, its owner, and the agents running on it."
          caption="A project board showing each task, its owner and its runs."
        />
      </section>

      <section className="works" aria-labelledby="works">
        <h2 id="works">Works with your stack</h2>
        <dl>
          <dt>Coding agents</dt>
          <dd>
            Claude Code, Codex, Grok Build, OpenCode and Cursor in T3 Code threads or shared
            terminals. They run on your machines under your own accounts. Uplink Room never runs an
            agent itself.
          </dd>
          <dt>Terminals</dt>
          <dd>Plain shells, tmux, herdr or Rex, shared over each machine&apos;s bridge.</dd>
          <dt>Team agents</dt>
          <dd>
            Hermes, OpenClaw and any A2A agent. Each one is added by a person and can do at most
            what that person can.
          </dd>
          <dt>Desktops</dt>
          <dd>Cua Spaces on your own machines, with one person in control at a time.</dd>
          <dt>Browsers</dt>
          <dd>
            Shared cloud browsers inside a channel, with optional saved logins you control.
          </dd>
          <dt>Files</dt>
          <dd>Markdown docs, canvases, PDFs and images, with comments pinned to the exact spot.</dd>
          <dt>Cloud machines</dt>
          <dd>Team Linux machines that spin up on demand and stop when idle.</dd>
        </dl>
      </section>

      <section className="closing" aria-labelledby="get">
        <h2 id="get">Get Uplink Room</h2>
        <p>
          Built for macOS, Windows and Linux. The macOS, Windows and AppImage builds keep themselves
          up to date.
        </p>
        <DownloadButton />
      </section>
    </>
  );
}
