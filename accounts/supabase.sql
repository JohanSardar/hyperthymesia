-- Run in the dedicated Hyperthymesia project. No journal or device credentials here.
create table public.hx_workspace (
  owner uuid primary key default auth.uid() references auth.users(id) on delete cascade,
  origin text not null
);
alter table public.hx_workspace enable row level security;
revoke all on public.hx_workspace from anon, authenticated;
grant select, insert, update on public.hx_workspace to authenticated;
create policy own_workspace on public.hx_workspace for all to authenticated
  using (owner = auth.uid()) with check (owner = auth.uid());

-- Only a digest is stored. The account portal never forwards a Supabase session
-- to a discovered host. Each ticket is tied to one destination and client.
create schema hx_private;
revoke all on schema hx_private from public, anon, authenticated;
create table hx_private.tickets (
  digest text primary key,
  owner uuid not null references auth.users(id) on delete cascade,
  origin text not null,
  client text not null,
  expires_at timestamptz not null
);
create function public.hx_issue(digest text, origin text, client text)
returns void language plpgsql security definer set search_path = '' as $$
begin
  if auth.uid() is null or (auth.jwt()->>'is_anonymous')::boolean is true
     or not exists (select 1 from auth.users where id = auth.uid() and email_confirmed_at is not null)
  then raise exception 'Sign in with a verified account'; end if;
  delete from hx_private.tickets where expires_at <= now();
  insert into hx_private.tickets values
    (digest, auth.uid(), origin, client, to_timestamp((auth.jwt()->>'exp')::bigint));
end $$;
revoke all on function public.hx_issue(text,text,text) from public, anon;
grant execute on function public.hx_issue(text,text,text) to authenticated;

create function public.hx_consume(secret text, destination text, purpose text)
returns uuid language sql security definer set search_path = '' as $$
  delete from hx_private.tickets
  where digest = encode(sha256(convert_to(secret, 'UTF8')), 'hex')
    and origin = destination and client = purpose and expires_at > now()
  returning owner;
$$;
revoke all on function public.hx_consume(text,text,text) from public;
grant execute on function public.hx_consume(text,text,text) to anon;
