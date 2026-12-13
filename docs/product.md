# Product specification

Zenv helps students and early-career candidates find startups worth contacting when there is no known suitable opening. Verified internship and full-time openings are a secondary feature. Small, independent, and bootstrapped teams are in scope. Candidates in India can discover companies worldwide.

## Candidate journey

| Step | User experience |
| --- | --- |
| Set preferences | Enter name, target role families, internship or full-time, sector interests, and preferred locations and work modes. Record where the user can work, willingness to relocate, and timezone overlap only when relevant. Mark each constraint required or preferred. Enable exploratory outreach explicitly. |
| Add evidence | Upload a text PDF résumé or paste text if extraction is unreliable. Add a portfolio link or optional public GitHub repositories. The initial friends pilot can use these sources. Private GitHub access follows separately. |
| Review the profile | Inspect each proposed skill or project claim alongside its résumé page, repo file, or portfolio excerpt. Confirm, correct, or remove it. Ask about personal ownership when the available evidence is from a team project. |
| Manage saved preferences | See what Zenv remembers for future matches and drafts. Change or forget an entry at any time. Keep one-off requests scoped to the current run. |
| Find matches | Start a search when the user clicks **Find matches** after confirming their profile. Show up to five distinct startups in **Cold outreach** and list **Open roles** separately. Show one main card per startup, with additional relevant jobs on that card. |
| Choose a recipient | Look for published work contacts and official channels when the user requests a contact for a selected company. If the lookup turns up no public contact, keep the company name, website, and fit explanation visible. Let the user provide a work address they found. |
| Draft and send | Generate an editable email only on request, using one verified company fact and one confirmed example of the candidate’s work. The user copies it or opens Gmail and sends it. For a role with an official application form, show **Apply on company site** and offer a short application note on request. |
| Track | The user marks a message sent, replied, or closed. Show outstanding follow-ups in the app. |

### GitHub picker

> **Which GitHub projects should we use to find your matches?**  
> Pick up to 3 public repos that show the kind of work you want to do, paste a public repo link, or skip this step.

List names and descriptions so the candidate can choose. If individual ownership is unclear, ask **What did you build in this project?** Keep the answer as a user-confirmed claim. When private GitHub support is added, use a read-only GitHub App and show the exact private excerpts before sending them to Kimi. The user can remove an excerpt, supply a work-only summary, or disconnect GitHub.

Kimi receives work evidence with personal identifiers and demographic information removed. The candidate can add any pronouns or gender disclosure they explicitly want to share in the final email editor. See [candidate identity and model inputs](ai-workflows.md#candidate-identity-and-model-inputs).

## What a usable result shows

| Field | What the user can learn |
| --- | --- |
| Why it fits | A concrete connection between their confirmed work and a documented company problem, product, or role requirement |
| Why now | An advertised listing or, when available, a dated event such as a launch, substantive release, funding announcement, accelerator cohort, or documented growth |
| Work eligibility | The advertised location, remote geography, required conditions, and an explicit eligibility state |
| Who or how to contact | A relevant person or team, a published work address when appropriate, or an official application or contact link |
| Evidence | Clickable source references and last-checked dates, including the source of a conflict when it affects the recommended action |

Show a startup under **Open roles** when it has a confirmed suitable opening. A startup can appear under **Cold outreach** when its verified product or work connects to a confirmed candidate example and there is no suitable opening in the available evidence. Unrelated openings and a lack of recent news still allow a strong outreach match. Use **No matching role found** where helpful. Show company headquarters separately from work location and use **Check eligibility** when a role’s remote geography is unclear. Show the official listing link and last checked date when available. Automatic job rechecks are deferred.

## Outreach behavior

- Prefer the designated application route for advertised roles. Respect explicit instructions about how applicants should contact the company.
- For an application form, show **Copy note** after the user requests a short note. The user submits the form.
- Require a selected recipient and two usable facts for a personalized draft. Ask for the missing fact if either side is weak.
- Offer **Copy email** and **Open Gmail**. Keep the outreach in draft state until the user selects **I sent this**.
- Use a configurable follow-up date with an initial default of seven calendar days. Manual reply or closure clears the reminder. A due reminder prompts the user to review their own inbox before following up.
- The MVP scope covers individual drafting and manual tracking. Gmail access, inbox monitoring, automated email delivery, and bulk outreach are post-MVP.

See the [ranking rules](discovery-and-ranking.md) and [draft workflow](ai-workflows.md#draft-outreach).
