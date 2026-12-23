# Enhanced S5.js Bridge Service Docker Image
# Copyright (c) 2025 Fabstir
# SPDX-License-Identifier: BUSL-1.1

FROM node:20-alpine

# Install basic utilities
RUN apk add --no-cache curl

# Create app directory
WORKDIR /app

# @julesl23/s5js from the npm registry at an exact pin (0.9.0-beta.58: folders of 1,000 entries
# or more keep their subfolders); npm ci so the lockfile decides every version.
COPY package.json package-lock.json ./
RUN npm ci --omit=dev

# Copy application code
COPY src/ ./src/

# Expose HTTP port
EXPOSE 5522

# Health check
HEALTHCHECK --interval=30s --timeout=10s --start-period=60s --retries=3 \
  CMD curl -f http://localhost:5522/health || exit 1

# Run as non-root user
RUN addgroup -g 1001 -S s5bridge && \
    adduser -S s5bridge -u 1001 -G s5bridge && \
    chown -R s5bridge:s5bridge /app

USER s5bridge

# Start the service
CMD ["node", "src/server.js"]
