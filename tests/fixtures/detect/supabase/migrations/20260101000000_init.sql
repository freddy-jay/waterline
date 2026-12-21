create table public.books (id uuid primary key, title text not null);
create table public.orders (id uuid primary key, paid boolean not null default false);

create function public.mark_paid(p_order uuid) returns void language sql as $$
  update public.orders set paid = true where id = p_order
$$;
