#!/bin/bash
# Helper script to cleanup all market-data-backend processes

echo "🧹 Cleaning up market-data-backend processes..."
echo ""

# Find all processes
PIDS=$(ps aux | grep -E "market-data-backend|market_data_backend" | grep -v grep | awk '{print $2}')

if [ -z "$PIDS" ]; then
  echo "✅ No processes found"
  exit 0
fi

# Show what we're killing
echo "Found processes:"
ps aux | grep -E "market-data-backend|market_data_backend" | grep -v grep | awk '{printf "  PID: %s | CPU: %s%% | MEM: %s%%\n", $2, $3, $4}'
echo ""

# Kill them
echo "Killing processes..."
for PID in $PIDS; do
  kill -9 $PID 2>/dev/null && echo "  ✅ Killed PID $PID"
done

sleep 1

# Verify
REMAINING=$(ps aux | grep -E "market-data-backend|market_data_backend" | grep -v grep | wc -l)
if [ $REMAINING -eq 0 ]; then
  echo ""
  echo "✅ All processes cleaned up"
  exit 0
else
  echo ""
  echo "⚠️  Warning: $REMAINING processes still running"
  ps aux | grep -E "market-data-backend|market_data_backend" | grep -v grep
  exit 1
fi
