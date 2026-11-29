-- The email of the person a document is sent in the name of, so the audit trail can name them
-- beside the API user that sent it.
alter table documents
  add column sender_email text check (char_length(sender_email) <= 254);
