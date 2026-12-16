// issue: an issue's life, as events in this repo's records. This file checks an event's shape only: its topic, a
// known verb, a data object; an opening names its stage (next, or blocked with what it waits on); a design or a ruling
// names its sources. Which move may follow which, and what proves a close, are not checked here.
package protocol

// A source: a key with pages, or a path with its sha256.
#Source: {key: string & !="", pages: string & !=""} | {path: string & !="", sha256: =~"^[0-9a-f]{12,64}$"}

#Priority: "p0" | "p1" | "p2" | "p3"

// A blocker: another issue (#<number> or the first 12 of its id), or a question for the owner with one recommendation.
#Blocker: =~"^#([0-9]+|[0-9a-f]{12})$" | close({question: string & !="", recommendation: string & !="", options?: [...string]})

#Event: {
	schema: 1
	topic:  =~"^issue/.+"
	// parked: team issue park's commit of what was left in the tree. merged: the merge queue's own merge commit.
	event: "opened" | "step" | "closed" | "reopened" | "dropped" | "reworded" | "design" | "ruling" | "parked" | "merged"
	at?:   string
	data: {...}
	if event == "opened" {
		data: {
			stage!: {name: "next", category: "next", ...} | {name: "blocked", category: "blocked", by: [#Blocker, ...#Blocker], ...}
			priority?: #Priority
			...
		}
	}
	if event == "step" || event == "reopened" {
		data: {priority?: #Priority, ...}
	}
	if event == "design" || event == "ruling" {
		data: {sources: [#Source, ...#Source], ours: [...string], ...}
	}
}
