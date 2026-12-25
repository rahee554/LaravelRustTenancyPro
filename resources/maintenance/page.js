// Asks about every half minute whether the site is open again, and then goes to its first page.
const home = document.querySelector('main').dataset.home;
const wait = () => 25000 + Math.random() * 10000;
const look = async () => {
  if (!document.hidden) {
    try {
      const answer = await fetch(location.href, { method: 'HEAD', redirect: 'manual', cache: 'no-store' });
      // The answer is 503 until maintenance is over; then it is a redirect, which reads as 0 here.
      if (answer.status < 500) return location.replace(home);
    } catch {
      // No connection: the next look may have one.
    }
  }
  setTimeout(look, wait());
};
setTimeout(look, wait());
