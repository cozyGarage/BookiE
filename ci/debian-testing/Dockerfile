FROM debian:testing

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        git \
        nodejs \
        locales \
        gettext \
        pkg-config \
        libssl-dev \
        libsecret-1-dev \
        libkrb5-dev \
        libsqlite3-dev \
        clang \
        dbus-daemon \
        docker-cli \
        docker-compose \
        gnome-keyring \
        libsecret-tools \
        libglib2.0-bin \
        openssh-client \
    && localedef -i en_US -f UTF-8 en_US.UTF-8 \
    && rm -rf /var/lib/apt/lists/*
