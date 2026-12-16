// chat: talk between sessions: a text, an ask, an answer. A missing verb is reported as an issue opened.
package protocol

#Event: {
	schema: 1
	topic:  =~"^chat/.+"
	event:  "text" | "ask" | "answer"
	at?:    string
	data: {...}
}
