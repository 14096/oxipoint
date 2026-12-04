use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Result,
    graph::*,
    http::{Body, RawRequest, encode_path},
};

/// What a sharing link allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkType {
    /// Read-only.
    View,
    /// Read and write.
    Edit,
    /// An embeddable read-only link (OneDrive personal).
    Embed,
}

impl LinkType {
    fn as_str(self) -> &'static str {
        match self {
            LinkType::View => "view",
            LinkType::Edit => "edit",
            LinkType::Embed => "embed",
        }
    }
}

/// Who can use a sharing link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkScope {
    /// Anyone with the link.
    Anonymous,
    /// Anyone in the organization.
    Organization,
    /// Only the people the link is shared with.
    Users,
}

impl LinkScope {
    fn as_str(self) -> &'static str {
        match self {
            LinkScope::Anonymous => "anonymous",
            LinkScope::Organization => "organization",
            LinkScope::Users => "users",
        }
    }
}

/// Settings of a sharing link for `DriveItemRequest::create_link`.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkOptions {
    link_type: LinkType,
    scope: Option<LinkScope>,
    expiration: Option<String>,
    password: Option<String>,
    retain_inherited: Option<bool>,
}

impl LinkOptions {
    /// A link of the given type. Without a scope the tenant's default applies.
    pub fn new(link_type: LinkType) -> Self {
        Self {
            link_type,
            scope: None,
            expiration: None,
            password: None,
            retain_inherited: None,
        }
    }

    /// Sets who can use the link.
    pub fn scope(mut self, scope: LinkScope) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Sets when the link expires (ISO 8601, for example `2030-01-01T00:00:00Z`).
    pub fn expires(mut self, when: impl Into<String>) -> Self {
        self.expiration = Some(when.into());
        self
    }

    /// Protects the link with a password (OneDrive personal only).
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// Keeps the permissions the item inherits when the link is created.
    pub fn retain_inherited_permissions(mut self, retain: bool) -> Self {
        self.retain_inherited = Some(retain);
        self
    }

    fn to_json(&self) -> Value {
        let mut v = json!({ "type": self.link_type.as_str() });
        if let Some(s) = self.scope {
            v["scope"] = s.as_str().into();
        }
        if let Some(e) = &self.expiration {
            v["expirationDateTime"] = e.clone().into();
        }
        if let Some(p) = &self.password {
            v["password"] = p.clone().into();
        }
        if let Some(r) = self.retain_inherited {
            v["retainInheritedPermissions"] = r.into();
        }
        v
    }
}

/// An invitation to a drive item for `DriveItemRequest::invite`.
#[derive(Debug, Clone, PartialEq)]
pub struct Invite {
    recipients: Vec<Value>,
    roles: Vec<String>,
    message: Option<String>,
    require_sign_in: bool,
    send_invitation: bool,
    retain_inherited: Option<bool>,
}

impl Invite {
    /// An invitation granting `roles` (`read` or `write`) that requires sign-in and sends an
    /// email.
    pub fn new<I, S>(roles: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            recipients: Vec::new(),
            roles: roles.into_iter().map(Into::into).collect(),
            message: None,
            require_sign_in: true,
            send_invitation: true,
            retain_inherited: None,
        }
    }

    /// Invites a person by email address.
    pub fn email(mut self, address: impl Into<String>) -> Self {
        self.recipients.push(json!({ "email": address.into() }));
        self
    }

    /// Invites a user or group by object id.
    pub fn object_id(mut self, id: impl Into<String>) -> Self {
        self.recipients.push(json!({ "objectId": id.into() }));
        self
    }

    /// Sets the text of the invitation.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// Whether recipients must sign in to use the item (default true).
    pub fn require_sign_in(mut self, yes: bool) -> Self {
        self.require_sign_in = yes;
        self
    }

    /// Whether the service sends the invitation email (default true).
    pub fn send_invitation(mut self, yes: bool) -> Self {
        self.send_invitation = yes;
        self
    }

    /// Keeps the permissions the item inherits.
    pub fn retain_inherited_permissions(mut self, retain: bool) -> Self {
        self.retain_inherited = Some(retain);
        self
    }

    fn to_json(&self) -> Value {
        let mut v = json!({
            "recipients": self.recipients,
            "roles": self.roles,
            "requireSignIn": self.require_sign_in,
            "sendInvitation": self.send_invitation,
        });
        if let Some(m) = &self.message {
            v["message"] = m.clone().into();
        }
        if let Some(r) = self.retain_inherited {
            v["retainInheritedPermissions"] = r.into();
        }
        v
    }
}

#[derive(Deserialize)]
struct Invited {
    #[serde(default)]
    value: Vec<Permission>,
}

collection!(
    /// The permissions of a drive item.
    ItemPermissionsRequest => Permission
);

impl ItemPermissionsRequest {
    /// A permission by id.
    pub fn by_id(&self, id: &str) -> ItemPermissionRequest {
        ItemPermissionRequest::new(self.t.clone(), format!("{}/{}", self.base, encode_path(id)))
    }
}

entity!(
    /// One permission of a drive item. Deleting it revokes the access it granted.
    ItemPermissionRequest => Permission
);

impl ItemPermissionRequest {
    /// Replaces the roles of the permission and returns the result.
    pub async fn update_roles<I, S>(&self, roles: I) -> Result<Permission>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let roles: Vec<String> = roles.into_iter().map(Into::into).collect();
        let mut req = RawRequest::new(Method::PATCH, self.base.as_str());
        req.body = Body::Json(json!({ "roles": roles }));
        self.t.send(&req).await?.json()
    }
}

impl DriveItemRequest {
    /// Creates a sharing link and returns it as a permission; see [`Permission::link_url`].
    pub async fn create_link(&self, options: &LinkOptions) -> Result<Permission> {
        let mut req = RawRequest::new(Method::POST, format!("{}/createLink", self.base));
        req.body = Body::Json(options.to_json());
        self.t.send(&req).await?.json()
    }

    /// Grants access to people and returns the permissions that were created.
    pub async fn invite(&self, invite: &Invite) -> Result<Vec<Permission>> {
        let mut req = RawRequest::new(Method::POST, format!("{}/invite", self.base));
        req.body = Body::Json(invite.to_json());
        Ok(self.t.send(&req).await?.json::<Invited>()?.value)
    }

    /// The permissions on this item.
    pub fn permissions(&self) -> ItemPermissionsRequest {
        ItemPermissionsRequest::new(self.t.clone(), format!("{}/permissions", self.base))
    }

    /// One permission of this item by id.
    pub fn permission(&self, id: &str) -> ItemPermissionRequest {
        self.permissions().by_id(id)
    }
}

/// Encodes a sharing URL as the share id Graph expects (`u!` and unpadded base64url).
pub(crate) fn encode_share_url(url: &str) -> String {
    format!("u!{}", URL_SAFE_NO_PAD.encode(url))
}

#[cfg(test)]
mod tests;
