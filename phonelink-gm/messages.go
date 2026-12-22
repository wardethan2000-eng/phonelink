package main

// Messages and chats as the app sees them (serve mode's `message` and
// `conversation` events, and `fetch` replies). Pure conversions from
// libgm's protobufs, tested in messages_test.go.

import (
	"strings"

	"go.mau.fi/mautrix-gmessages/pkg/libgm/gmproto"
)

type member struct {
	Number string `json:"number"`
	Name   string `json:"name,omitempty"`
}

// convEvent is one chat. Chat is the member key (as delete and mark_read
// take); Conv is Google's id, which the newer requests take.
type convEvent struct {
	Event    string   `json:"event"`
	Chat     string   `json:"chat"`
	Conv     string   `json:"conv"`
	Name     string   `json:"name,omitempty"`
	Members  []member `json:"members"`
	Group    bool     `json:"group"`
	RCS      bool     `json:"rcs"`
	ReadOnly bool     `json:"read_only,omitempty"`
	Archived bool     `json:"archived,omitempty"`
	// Pinned on the phone; Blocked: moved to spam or blocked.
	Pinned   bool   `json:"pinned,omitempty"`
	Blocked  bool   `json:"blocked,omitempty"`
	Unread   bool   `json:"unread"`
	LastTSms int64  `json:"last_ts_ms"`
	Preview  string `json:"preview,omitempty"`
}

type attachment struct {
	ID   string `json:"id"`
	Mime string `json:"mime,omitempty"`
	Name string `json:"name,omitempty"`
	Size int64  `json:"size,omitempty"`
	// Key decrypts the file (base64 in JSON); the download op takes it back.
	Key []byte `json:"key,omitempty"`
	// Thumb: only a small preview is on Google's side so far; the phone
	// sends the full file when asked, and the message comes again.
	Thumb bool `json:"thumb,omitempty"`
	// Part is the attachment's own id in its message (for the full size).
	Part string `json:"part,omitempty"`
	// Preview is Google's small copy (a JPEG), when there is one besides
	// the file itself: what to show when the file can't be opened here
	// (HEIC photos on a computer without an HEVC decoder).
	PreviewID  string `json:"preview_id,omitempty"`
	PreviewKey []byte `json:"preview_key,omitempty"`
}

// msgEvent is one message. Status is one of sending, sent, delivered,
// read, failed (mine) or received (theirs). Old marks messages the phone
// replays on connect rather than new ones.
type msgEvent struct {
	Event       string       `json:"event,omitempty"`
	Conv        string       `json:"conv"`
	Msg         string       `json:"msg"`
	TmpID       string       `json:"tmp_id,omitempty"`
	TSms        int64        `json:"ts_ms"`
	FromMe      bool         `json:"from_me"`
	From        string       `json:"from,omitempty"`
	Name        string       `json:"name,omitempty"`
	Text        string       `json:"text"`
	Status      string       `json:"status"`
	RCS         bool         `json:"rcs"`
	Deleted     bool         `json:"deleted,omitempty"`
	Old         bool         `json:"old,omitempty"`
	Attachments []attachment `json:"attachments,omitempty"`
	// ReplyTo is the msg this one answers (RCS replies).
	ReplyTo   string     `json:"reply_to,omitempty"`
	Reactions []reaction `json:"reactions,omitempty"`
}

// reaction is one emoji on a message: how many, whether I am one of them,
// and the numbers of the others.
type reaction struct {
	Emoji string   `json:"emoji"`
	Count int      `json:"count"`
	Mine  bool     `json:"mine,omitempty"`
	By    []string `json:"by,omitempty"`
}

// selfIDs: my participant ids in a chat. "1" is always me (as mautrix
// has it); so is anyone with one of my numbers.
func selfIDs(conv *gmproto.Conversation) map[string]bool {
	ids := map[string]bool{"1": true}
	if d := conv.GetDefaultOutgoingID(); d != "" {
		ids[d] = true
	}
	mine := map[string]bool{}
	for _, p := range conv.GetParticipants() {
		if p.GetIsMe() {
			if k := phoneKey(participantNumber(p)); k != "" {
				mine[k] = true
			}
		}
	}
	for _, p := range conv.GetParticipants() {
		id := p.GetID().GetParticipantID()
		if id != "" && (p.GetIsMe() || mine[phoneKey(participantNumber(p))]) {
			ids[id] = true
		}
	}
	return ids
}

// reactionEmoji: what to show for a reaction, as mautrix does ("" = skip).
func reactionEmoji(d *gmproto.ReactionData) string {
	switch d.GetType() {
	case gmproto.EmojiType_EMOTIFY:
		return ""
	case gmproto.EmojiType_CUSTOM:
		return d.GetUnicode()
	}
	if e := d.GetType().Unicode(); e != "" {
		return e
	}
	return d.GetUnicode()
}

// reactions groups a message's reactions by emoji.
func reactions(m *gmproto.Message, conv *gmproto.Conversation) []reaction {
	self := selfIDs(conv)
	numberOf := map[string]string{}
	for _, p := range conv.GetParticipants() {
		numberOf[p.GetID().GetParticipantID()] = participantNumber(p)
	}
	var out []reaction
	for _, r := range m.GetReactions() {
		emoji := reactionEmoji(r.GetData())
		if emoji == "" || len(r.GetParticipantIDs()) == 0 {
			continue
		}
		i := 0
		for i < len(out) && out[i].Emoji != emoji {
			i++
		}
		if i == len(out) {
			out = append(out, reaction{Emoji: emoji})
		}
		for _, id := range r.GetParticipantIDs() {
			out[i].Count++
			if self[id] {
				out[i].Mine = true
			} else if n := numberOf[id]; n != "" {
				out[i].By = append(out[i].By, n)
			}
		}
	}
	return out
}

// reactionAction: the app's "add" / "remove" / "switch".
func reactionAction(s string) (gmproto.SendReactionRequest_Action, bool) {
	switch s {
	case "add":
		return gmproto.SendReactionRequest_ADD, true
	case "remove":
		return gmproto.SendReactionRequest_REMOVE, true
	case "switch":
		return gmproto.SendReactionRequest_SWITCH, true
	}
	return 0, false
}

// reactionRequest, as the mautrix bridge sends one: the chat's SIM with
// add and switch, none with remove.
func reactionRequest(conv *gmproto.Conversation, sims []*gmproto.SIMCard, msg, emoji string, act gmproto.SendReactionRequest_Action) *gmproto.SendReactionRequest {
	req := &gmproto.SendReactionRequest{MessageID: msg, ReactionData: gmproto.MakeReactionData(emoji), Action: act}
	if act != gmproto.SendReactionRequest_REMOVE {
		sim, _ := chatSIM(conv, sims)
		req.SIMPayload = sim.GetSIMData().GetSIMPayload()
	}
	return req
}

func participantNumber(p *gmproto.Participant) string {
	if n := p.GetID().GetNumber(); n != "" {
		return n
	}
	return p.GetFormattedNumber()
}

func members(conv *gmproto.Conversation) []member {
	mine := map[string]bool{}
	for _, p := range conv.GetParticipants() {
		if p.GetIsMe() {
			if k := phoneKey(participantNumber(p)); k != "" {
				mine[k] = true
			}
		}
	}
	out := []member{}
	seen := map[string]bool{}
	for _, p := range conv.GetParticipants() {
		n := participantNumber(p)
		k := phoneKey(n)
		if p.GetIsMe() || n == "" || mine[k] || seen[k] {
			continue
		}
		seen[k] = true
		name := p.GetFullName()
		if name == n || name == p.GetFormattedNumber() {
			name = ""
		}
		out = append(out, member{Number: n, Name: name})
	}
	return out
}

func conversationEvent(conv *gmproto.Conversation) (convEvent, bool) {
	if conv.GetStatus() == gmproto.ConversationStatus_DELETED {
		return convEvent{}, false
	}
	key := keySet(others(conv))
	ms := members(conv)
	if key == "" {
		// A chat with only me (texting my own number): I am its member.
		var mine []string
		for _, p := range conv.GetParticipants() {
			if p.GetIsMe() && participantNumber(p) != "" {
				mine = append(mine, participantNumber(p))
			}
		}
		if key = keySet(mine); key == "" {
			return convEvent{}, false
		}
		ms = []member{{Number: mine[0]}}
	}
	name := conv.GetName()
	if !conv.GetIsGroupChat() && len(ms) == 1 && (name == ms[0].Number || name == "") {
		name = ""
	}
	return convEvent{
		Event:    "conversation",
		Chat:     key,
		Conv:     conv.GetConversationID(),
		Name:     name,
		Members:  ms,
		Group:    conv.GetIsGroupChat(),
		RCS:      conv.GetType() == gmproto.ConversationType_RCS,
		ReadOnly: conv.GetReadOnly(),
		Archived: conv.GetStatus() == gmproto.ConversationStatus_ARCHIVED || conv.GetStatus() == gmproto.ConversationStatus_KEEP_ARCHIVED,
		Pinned:   conv.GetPinned(),
		Blocked:  conv.GetStatus() == gmproto.ConversationStatus_SPAM_FOLDER || conv.GetStatus() == gmproto.ConversationStatus_BLOCKED_FOLDER,
		Unread:   conv.GetUnread(),
		// Google's timestamps are microseconds.
		LastTSms: conv.GetLastMessageTimestamp() / 1000,
		Preview:  conv.GetLatestMessage().GetDisplayContent(),
	}, true
}

// statusName reduces libgm's message status to the few the app shows.
// skip: states that are not a message yet (an MMS still downloading) or
// not a message at all (tombstones such as "group created").
func statusName(s gmproto.MessageStatusType) (name string, fromMe, deleted, skip bool) {
	switch {
	case s == gmproto.MessageStatusType_INCOMING_AUTO_DOWNLOADING,
		s == gmproto.MessageStatusType_INCOMING_RETRYING_AUTO_DOWNLOAD:
		return "", false, false, true
	case s >= 200:
		return "", false, false, true
	case s == gmproto.MessageStatusType_OUTGOING_DELETED:
		return "sent", true, true, false
	case s == gmproto.MessageStatusType_INCOMING_DELETED:
		return "received", false, true, false
	case s >= 100:
		return "received", false, false, false
	}
	switch s {
	case gmproto.MessageStatusType_OUTGOING_COMPLETE:
		return "sent", true, false, false
	case gmproto.MessageStatusType_OUTGOING_DELIVERED:
		return "delivered", true, false, false
	case gmproto.MessageStatusType_OUTGOING_DISPLAYED:
		return "read", true, false, false
	case gmproto.MessageStatusType_OUTGOING_FAILED_GENERIC,
		gmproto.MessageStatusType_OUTGOING_FAILED_EMERGENCY_NUMBER,
		gmproto.MessageStatusType_OUTGOING_CANCELED,
		gmproto.MessageStatusType_OUTGOING_FAILED_TOO_LARGE,
		gmproto.MessageStatusType_OUTGOING_FAILED_RECIPIENT_LOST_RCS,
		gmproto.MessageStatusType_OUTGOING_FAILED_NO_RETRY_NO_FALLBACK,
		gmproto.MessageStatusType_OUTGOING_FAILED_RECIPIENT_DID_NOT_DECRYPT,
		gmproto.MessageStatusType_OUTGOING_FAILED_RECIPIENT_LOST_ENCRYPTION,
		gmproto.MessageStatusType_OUTGOING_FAILED_RECIPIENT_DID_NOT_DECRYPT_NO_MORE_RETRY,
		gmproto.MessageStatusType_OUTGOING_FAILED_RECIPIENT_NEGATIVE_DELIVERY,
		gmproto.MessageStatusType_MESSAGE_STATUS_OUTGOING_FAILED_EMERGENCY_PROTOCOL_DETERMINATION_MESSAGE,
		gmproto.MessageStatusType_OUTGOING_RESTRICTED,
		gmproto.MessageStatusType_OUTGOING_FAILED_TO_ENCRYPT:
		return "failed", true, false, false
	case gmproto.MessageStatusType_STATUS_UNKNOWN:
		return "received", false, false, false
	}
	return "sending", true, false, false
}

// messageEvent converts one message; conv (may be nil) names the sender.
func messageEvent(m *gmproto.Message, conv *gmproto.Conversation) (msgEvent, bool) {
	status, fromMe, deleted, skip := statusName(m.GetMessageStatus().GetStatus())
	if skip || m.GetMessageID() == "" {
		return msgEvent{}, false
	}
	if m.GetParticipantID() == "1" || m.GetSenderParticipant().GetIsMe() {
		fromMe = true
		if status == "received" {
			status = "sent"
		}
	}
	ev := msgEvent{
		Event:  "message",
		Conv:   m.GetConversationID(),
		Msg:    m.GetMessageID(),
		TmpID:  m.GetTmpID(),
		TSms:   m.GetTimestamp() / 1000,
		FromMe: fromMe,
		Status: status,
		// Message.Type: 1 = SMS, 2/3 = MMS, 4+ = RCS (libgm's notes).
		RCS:     m.GetType() >= 4 || (m.GetType() == 0 && conv.GetType() == gmproto.ConversationType_RCS),
		Deleted: deleted,
	}
	if !fromMe {
		sender := m.GetSenderParticipant()
		if sender == nil && conv != nil {
			for _, p := range conv.GetParticipants() {
				if p.GetID().GetParticipantID() == m.GetParticipantID() {
					sender = p
					break
				}
			}
		}
		if sender != nil {
			ev.From = participantNumber(sender)
			if n := sender.GetFullName(); n != ev.From && n != sender.GetFormattedNumber() {
				ev.Name = n
			}
		}
	}
	var text []string
	for _, info := range m.GetMessageInfo() {
		if c := info.GetMessageContent(); c != nil && c.GetContent() != "" {
			text = append(text, c.GetContent())
		}
		if mc := info.GetMediaContent(); mc != nil {
			a := attachment{ID: mc.GetMediaID(), Mime: mc.GetMimeType(), Name: mc.GetMediaName(), Size: mc.GetSize(), Key: mc.GetDecryptionKey(), Part: info.GetActionMessageID()}
			if a.ID == "" && mc.GetThumbnailMediaID() != "" {
				a.ID, a.Key, a.Thumb = mc.GetThumbnailMediaID(), mc.GetThumbnailDecryptionKey(), true
			} else if t := mc.GetThumbnailMediaID(); t != "" && t != a.ID {
				a.PreviewID, a.PreviewKey = t, mc.GetThumbnailDecryptionKey()
			}
			if a.ID == "" {
				continue // not on Google's side yet (still uploading)
			}
			ev.Attachments = append(ev.Attachments, a)
		}
	}
	if s := m.GetSubject(); s != "" {
		text = append([]string{s}, text...)
	}
	ev.Text = strings.Join(text, "\n")
	ev.ReplyTo = m.GetReplyMessage().GetMessageID()
	ev.Reactions = reactions(m, conv)
	return ev, true
}

// sendRequest builds a text send the way gmcli and the mautrix bridge do:
// from the chat's own SIM when the phone told us its SIMs, else the
// legacy form (no SIM, the phone picks).
// media, if set, is an uploaded file sent with (or without) the text.
// replyTo, if set, makes it an RCS reply to that message.
func sendRequest(conv *gmproto.Conversation, sims []*gmproto.SIMCard, text string, media *gmproto.MediaContent, tmpID, replyTo string) *gmproto.SendMessageRequest {
	req := buildSend(conv, sims, text, media, tmpID)
	if replyTo != "" {
		req.Reply = &gmproto.ReplyPayload{MessageID: replyTo}
	}
	return req
}

// chatSIM: the SIM a chat sends from, and its participant id.
func chatSIM(conv *gmproto.Conversation, sims []*gmproto.SIMCard) (*gmproto.SIMCard, string) {
	var sim *gmproto.SIMCard
	outgoing := conv.GetDefaultOutgoingID()
	for _, s := range sims {
		if s.GetSIMParticipant().GetID() == outgoing {
			sim = s
		}
	}
	if sim == nil && len(sims) == 1 {
		sim = sims[0]
		if outgoing == "" {
			outgoing = sim.GetSIMParticipant().GetID()
		}
	}
	return sim, outgoing
}

func buildSend(conv *gmproto.Conversation, sims []*gmproto.SIMCard, text string, media *gmproto.MediaContent, tmpID string) *gmproto.SendMessageRequest {
	var infos []*gmproto.MessageInfo
	if media != nil {
		infos = append(infos, &gmproto.MessageInfo{Data: &gmproto.MessageInfo_MediaContent{MediaContent: media}})
	}
	if text != "" {
		infos = append(infos, &gmproto.MessageInfo{Data: &gmproto.MessageInfo_MessageContent{MessageContent: &gmproto.MessageContent{Content: text}}})
	}
	id := conv.GetConversationID()
	sim, outgoing := chatSIM(conv, sims)
	if sim == nil && media == nil {
		return &gmproto.SendMessageRequest{
			ConversationID: id,
			TmpID:          tmpID,
			MessagePayload: &gmproto.MessagePayload{
				ConversationID:        id,
				TmpID:                 tmpID,
				TmpID2:                tmpID,
				MessagePayloadContent: &gmproto.MessagePayloadContent{MessageContent: &gmproto.MessageContent{Content: text}},
			},
		}
	}
	forceRCS := sim.GetRCSChats().GetEnabled() &&
		conv.GetSendMode() == gmproto.ConversationSendMode_SEND_MODE_AUTO &&
		(conv.GetType() == gmproto.ConversationType_RCS || conv.GetType() == gmproto.ConversationType_UNKNOWN_CONVERSATION_TYPE)
	return &gmproto.SendMessageRequest{
		ConversationID: id,
		TmpID:          tmpID,
		ForceRCS:       forceRCS,
		SIMPayload:     sim.GetSIMData().GetSIMPayload(),
		MessagePayload: &gmproto.MessagePayload{
			ConversationID: id,
			ParticipantID:  outgoing,
			TmpID:          tmpID,
			TmpID2:         tmpID,
			MessageInfo:    infos,
		},
	}
}

// thumbParts: the parts of a message that are only previews so far.
func thumbParts(ev msgEvent) []string {
	var out []string
	for _, a := range ev.Attachments {
		if a.Thumb && a.Part != "" {
			out = append(out, a.Part)
		}
	}
	return out
}

// chatChange: the update_chat request for one change ("archive", "unarchive",
// "mute", "unmute", "block", "spam" (block and report), "unblock").
func chatChange(conv, change string) (*gmproto.UpdateConversationRequest, bool) {
	status := func(s gmproto.ConversationStatus) *gmproto.UpdateConversationRequest {
		return &gmproto.UpdateConversationRequest{
			ConversationID: conv,
			Data: &gmproto.UpdateConversationRequest_UpdateData{UpdateData: &gmproto.UpdateConversationData{
				ConversationID: conv, Data: &gmproto.UpdateConversationData_Status{Status: s},
			}},
		}
	}
	mute := func(m gmproto.ConversationMuteStatus) *gmproto.UpdateConversationRequest {
		return &gmproto.UpdateConversationRequest{
			ConversationID: conv,
			Data: &gmproto.UpdateConversationRequest_UpdateData{UpdateData: &gmproto.UpdateConversationData{
				ConversationID: conv, Data: &gmproto.UpdateConversationData_Mute{Mute: m},
			}},
		}
	}
	action := func(a gmproto.ConversationActionStatus) *gmproto.UpdateConversationRequest {
		return &gmproto.UpdateConversationRequest{Action: a, ConversationID: conv}
	}
	switch change {
	case "archive":
		return status(gmproto.ConversationStatus_ARCHIVED), true
	case "unarchive":
		return status(gmproto.ConversationStatus_ACTIVE), true
	case "mute":
		return mute(gmproto.ConversationMuteStatus_MUTE), true
	case "unmute":
		return mute(gmproto.ConversationMuteStatus_UNMUTE), true
	case "block":
		return action(gmproto.ConversationActionStatus_BLOCK), true
	case "spam":
		return action(gmproto.ConversationActionStatus_BLOCK_AND_REPORT), true
	case "unblock":
		return action(gmproto.ConversationActionStatus_UNBLOCK), true
	}
	return nil, false
}

// blockTries: the shapes of a block, block-and-report or unblock request to
// try in turn. The phone refused the bare action (no number, 2026-11-08);
// the phone took the number plus action5 (2026-11-08, block), so that goes
// first; the other shapes stay as fallbacks.
func blockTries(conv, phone string, a gmproto.ConversationActionStatus) []*gmproto.UpdateConversationRequest {
	bare := &gmproto.UpdateConversationRequest{Action: a, ConversationID: conv}
	if phone == "" {
		return []*gmproto.UpdateConversationRequest{bare}
	}
	withPhone := func(action5 bool) *gmproto.UpdateConversationRequest {
		r := &gmproto.UpdateConversationRequest{
			Action:         a,
			ConversationID: conv,
			Data: &gmproto.UpdateConversationRequest_DeleteData{
				DeleteData: &gmproto.DeleteConversationData{ConversationID: conv, Phone: &phone},
			},
		}
		if action5 {
			r.Action5 = &gmproto.ConversationAction5{Field2: true}
		}
		return r
	}
	return []*gmproto.UpdateConversationRequest{withPhone(true), withPhone(false), bare}
}

// otherNumber: the other person's number in a one-to-one chat ("" otherwise).
func otherNumber(c *gmproto.Conversation) string {
	if c.GetIsGroupChat() {
		return ""
	}
	for _, p := range c.GetParticipants() {
		if p.GetIsVisible() && !p.GetIsMe() && p.GetID().GetNumber() != "" {
			return p.GetID().GetNumber()
		}
	}
	for _, p := range c.GetParticipants() {
		if !p.GetIsMe() && p.GetID().GetNumber() != "" {
			return p.GetID().GetNumber()
		}
	}
	return ""
}
