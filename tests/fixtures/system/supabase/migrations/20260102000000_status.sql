-- The status reads the connection now.
create or replace function public.courier_status() returns boolean language sql stable as $$
  select exists (select 1 from public.courier_links c where c.user_id = auth.uid())
$$;
create function public.courier_status(p_user uuid) returns boolean language sql stable as $$
  select exists (select 1 from public.courier_links c where c.user_id = p_user)
$$;
alter table public.profiles add column bio text;
