#!/bin/sh
# Count primes below N with a shell loop: a small CPU benchmark.
n=${1:-1000}; count=0; i=2
while [ $i -lt $n ]; do
  j=2; p=1
  while [ $((j * j)) -le $i ]; do
    if [ $((i % j)) -eq 0 ]; then p=0; break; fi
    j=$((j + 1))
  done
  count=$((count + p)); i=$((i + 1))
done
echo "$count primes below $n"
