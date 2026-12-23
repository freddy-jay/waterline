create table public.profiles (
  id uuid primary key,
  display_name text not null
);
alter table public.profiles enable row level security;
create policy "profiles_read" on public.profiles for select to authenticated using (id = auth.uid());

create table public.courier_links (
  user_id uuid primary key references public.profiles (id) on delete cascade,
  account_id bigint not null
);

create function public.touch_connection() returns trigger language plpgsql as $$
begin
  new.account_id := coalesce(new.account_id, 0);
  return new;
end $$;
create trigger courier_touch before insert on public.courier_links for each row execute function public.touch_connection();

-- Unlink one user from the courier.
create function public.courier_unlink(p_user uuid) returns void
language plpgsql security definer set search_path = '' as $$
begin
  delete from public.courier_links where user_id = p_user;
end $$;

create function public.courier_unlink_account(p_account bigint) returns int
language plpgsql security definer set search_path = '' as $$
declare v_user uuid; v_n int := 0;
begin
  for v_user in select user_id from public.courier_links where account_id = p_account loop
    perform public.courier_unlink(v_user);
    v_n := v_n + 1;
  end loop;
  return v_n;
end $$;
grant execute on function public.courier_unlink_account(bigint) to service_role;

create function public.courier_status() returns boolean language sql stable as $$
  select false
$$;

create function public.purge_courier() returns void language sql as $$
  delete from public.courier_links where account_id = 0
$$;
do $$ begin
  perform cron.schedule('purge-courier', '17 3 * * *', 'select public.purge_courier()');
end $$;

create function public.notify_push() returns void language plpgsql as $$
declare v_url text;
begin
  select decrypted_secret into v_url from vault.decrypted_secrets where name = 'notify_url';
  perform net.http_post(url := v_url, body := '{}'::jsonb);
end $$;

create function public.rebuild(p_table text) returns void language plpgsql as $$
begin
  execute format('delete from %I', p_table);
end $$;
