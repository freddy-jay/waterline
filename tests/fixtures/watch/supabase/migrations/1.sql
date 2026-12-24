create table public.orders (id int primary key, total int);
create table public.visits (at timestamptz);
create function public.order_total() returns int language sql as $$ select sum(total) from public.orders $$;
create function public.visit() returns void language sql as $$ insert into public.visits values (now()) $$;
create function public.pay() returns void language sql as $$ update public.orders set total = 0 $$;
